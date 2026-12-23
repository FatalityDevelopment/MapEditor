//! The panel on the right of the Asset Viewer: what is known of what is chosen, what can be done with it, and the
//! fields of what can be changed in it.

use std::{path::PathBuf, rc::Rc};

use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use map_editor::{
    Res, matrix,
    media::movie,
    models,
    places::{self, Kind, Place, Thing, View},
    zipper::clutter::Placement,
};
use serde_json::json;

use super::{
    asset_look::{Show, value_text},
    asset_page::{AssetPage, near},
    fields::{labeled, panel, row, section, tip},
    fx,
    model_page::picture_types,
    model_side::{buttons, palette},
    model_view::Named,
    viewport::CHANNEL,
};
use crate::{
    base::icons::{self, Glyph},
    platform::{
        dialogs::{self, FileType},
        notifications,
    },
    workbench::page,
};

type Work = Box<dyn FnOnce(PathBuf) -> Res<PathBuf> + Send>;

fn wrote(to: PathBuf, data: Vec<u8>) -> Res<PathBuf> {
    std::fs::write(&to, data).map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(to)
}

impl AssetPage {
    /// Asks where to write a file, and writes it off the UI thread.
    fn export(
        &self,
        title: &str,
        name: &str,
        kind: FileType,
        work: Work,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = near(&self.place.path);
        let picked = dialogs::save_file(window, cx, title, &dir, name, &[kind]);
        cx.spawn(async move |_, cx| {
            let Some(to) = picked.await else { return };
            let done = cx.background_executor().spawn(async move { work(to) });
            let done = done.await;
            cx.update(|cx| match done {
                Ok(to) => notifications::info(cx, format!("Wrote {}.", to.display())),
                Err(e) => notifications::error(cx, e, CHANNEL),
            });
        })
        .detach();
    }

    /// Asks for a file, then goes on with it here.
    fn with_file(
        &self,
        title: &str,
        types: &[FileType],
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let picked = dialogs::open_file(window, cx, title, types);
        cx.spawn(async move |this, cx| {
            if let Some(path) = picked.await {
                let _ = this.update(cx, |this, cx| then(this, path, cx));
            }
        })
        .detach();
    }

    fn button(
        &self,
        name: &'static str,
        glyph: Glyph,
        about: &'static str,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id = SharedString::from(format!("asset-do-{name}"));
        let button = page::tool(id, glyph, Some(name.into()), true, false);
        tip(button, about)
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
            .into_any_element()
    }

    pub fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.fields.begin();
        let (place, thing) = self.chosen.clone()?;
        let look = &self.shown.as_ref()?.look;
        let (name, kind) = (look.name.clone(), look.kind);
        let facts = look.facts.iter().map(|(k, v)| {
            let v = div().text_size(px(12.)).child(v.clone());
            labeled(*k, v).items_start().into_any_element()
        });
        let mut body: Vec<AnyElement> = facts.collect();
        let title = div()
            .flex_none()
            .p(px(12.))
            .pb(px(0.))
            .child(div().truncate().child(name.clone()))
            .child(page::muted(kind.name()).text_size(px(11.)));
        body.push(self.open_with(&place, thing.as_ref(), kind, cx));
        body.push(self.files_part(&place, thing.as_ref(), &name, kind, cx));
        body.extend(self.edits(&place, window, cx));
        Some(panel("asset-side", title, body).into_any_element())
    }

    /// The editors it can be opened in.
    fn open_with(
        &self,
        place: &Place,
        thing: Option<&Thing>,
        kind: Kind,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut all = Vec::new();
        if kind.is_open() && thing.is_none() {
            let to = place.clone();
            all.push(self.button(
                "Open",
                icons::FOLDER_OPENED,
                "Go into it",
                cx,
                move |this, _, cx| this.go(to.clone(), cx),
            ));
        }
        let package = place.package();
        let whole = kind == Kind::Package || matches!(kind, Kind::Scene | Kind::Clutter);
        if whole {
            let path = package.clone();
            all.push(self.button(
                "Map Editor",
                icons::GLOBE,
                "Open the map it is of",
                cx,
                move |_, window, cx| super::show(&path, window, cx),
            ));
        }
        let model = match thing {
            Some(Thing::Model { archive, name }) => Some(Named {
                archive: archive.clone(),
                name: name.clone(),
            }),
            _ => None,
        };
        if model.is_some() || matches!(kind, Kind::Package | Kind::Models | Kind::Texture) {
            let (path, model) = (package.clone(), model.clone());
            all.push(self.button(
                "Model Editor",
                icons::LAYERS,
                "Open it to be changed",
                cx,
                move |_, window, cx| super::show_models(&path, model.clone(), window, cx),
            ));
        }
        let own = matches!(
            kind,
            Kind::Package | Kind::Clip | Kind::Clips | Kind::Effects
        );
        let person = model.filter(|m| m.name.to_uppercase().starts_with("MESH_"));
        if own || person.is_some() {
            all.push(self.button(
                "Animation Editor",
                icons::PLAY_CIRCLE,
                "Open the package's clips and characters",
                cx,
                move |_, window, cx| super::show_clips(&package, person.clone(), window, cx),
            ));
        }
        buttons(all)
    }

    /// What writes it to a file, and what puts a file in its place.
    fn files_part(
        &self,
        place: &Place,
        thing: Option<&Thing>,
        name: &str,
        kind: Kind,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut all = Vec::new();
        let shown = self.shown.as_ref().map(|s| &s.show);
        let png = || FileType::new("PNG picture", &["png"]);
        if let Some(Show::Picture { .. }) = shown {
            let file = format!("{name}.png");
            all.push(self.button(
                "Export PNG…",
                icons::SAVE,
                "Write the picture to a file",
                cx,
                move |this, window, cx| {
                    let Some(Show::Picture { picture, .. }) = this.shown.as_ref().map(|s| &s.show)
                    else {
                        return;
                    };
                    let picture = picture.clone();
                    let work: Work = Box::new(move |to| wrote(to, picture.to_png()?));
                    this.export("Export the Picture To", &file, png(), work, window, cx);
                },
            ));
        }
        if let Some(sound) = self.sound() {
            let file = match self.at {
                Some(i) => format!("{name}-{}.wav", i + 1),
                None => format!("{name}.wav"),
            };
            all.push(self.button(
                "Export WAV…",
                icons::SAVE,
                "Write the sound to a file",
                cx,
                move |this, window, cx| {
                    let sound = sound.clone();
                    let work: Work = Box::new(move |to| wrote(to, sound.to_wav()));
                    let kind = FileType::new("WAV sound", &["wav"]);
                    this.export("Export the Sound To", &file, kind, work, window, cx);
                },
            ));
        }
        if let Some(Show::Film(f)) = shown {
            let (path, file) = (f.path.clone(), format!("{name}.mp4"));
            all.push(self.button("Export MP4…", icons::SAVE, "Write the film, with its sound, to a file anything plays", cx, move |this, window, cx| {
                let path = path.clone();
                let work: Work = Box::new(move |to| {
                    let tool = movie::ffmpeg().ok_or(
                        "Films are converted with ffmpeg, which is not installed. Get it with: winget install ffmpeg",
                    )?;
                    movie::to_mp4(&tool, &path, &to)?;
                    Ok(to)
                });
                let kind = FileType::new("MP4 film", &["mp4"]);
                this.export("Export the Film To", &file, kind, work, window, cx);
            }));
        }
        if let (Some(Thing::Model { archive, name }), Some(map)) = (thing, self.map(cx)) {
            let of = (archive.clone(), name.clone());
            all.push(self.button(
                "Export OBJ…",
                icons::SAVE,
                "Write the model with its textures into a folder",
                cx,
                move |_, _, cx| {
                    let picked = super::pick_folder("Export the Model To", cx);
                    let (map, of) = (map.clone(), of.clone());
                    cx.spawn(async move |_, cx| {
                        let Some(dir) = picked.await else { return };
                        cx.update(|cx| {
                            let p = &map.read(cx).session.package;
                            let done = p
                                .model(&of.0, &of.1)
                                .ok_or_else(|| "The model is no longer there.".to_owned())
                                .and_then(|m| models::export_obj(p, m, &dir));
                            match done {
                                Ok(_) => notifications::info(
                                    cx,
                                    format!("Wrote it to {}.", dir.display()),
                                ),
                                Err(e) => notifications::error(cx, e, CHANNEL),
                            }
                        });
                    })
                    .detach();
                },
            ));
        }
        let any = || FileType::new("Every file", &["*"]);
        let is_file = !matches!(kind, Kind::Folder | Kind::Disc | Kind::Group) && thing.is_none();
        if is_file {
            let (of, file) = (place.clone(), name.to_owned());
            all.push(self.button(
                "Extract…",
                icons::COPY,
                "Write its bytes, as they are, to a file",
                cx,
                move |this, window, cx| {
                    let of = of.clone();
                    let open = this.map(cx).map(|m| m.read(cx).session.package.clone());
                    let work: Work =
                        Box::new(move |to| wrote(to, places::bytes(&of, open.as_ref())?.to_vec()));
                    this.export("Extract To", &file, any(), work, window, cx);
                },
            ));
        }
        let is_record =
            is_file && (!place.inner.is_empty() || kind != Kind::Package) && kind != Kind::Movie;
        if is_record {
            let of = place.clone();
            all.push(self.button(
                "Replace…",
                icons::EDIT,
                "Put a file of yours in its place",
                cx,
                move |this, window, cx| {
                    let of = of.clone();
                    this.with_file("Replace It With", &[any()], window, cx, |this, path, cx| {
                        this.edit_record(of, "replaceRecord", json!({ "path": path }), cx)
                    });
                },
            ));
        }
        let is_package = |p: &Place| p.inner.is_empty() && p.package() == p.path;
        if is_file && kind.is_open() {
            let of = place.clone();
            all.push(self.button(
                "Add a File…",
                icons::ADD,
                "Put a file of yours in it",
                cx,
                move |this, window, cx| {
                    let of = of.clone();
                    this.with_file("Add to It", &[any()], window, cx, move |this, path, cx| {
                        match is_package(&of) {
                            true => this.repack(of.path.clone(), Some(path), None, cx),
                            false => this.edit_record(of, "addRecord", json!({ "path": path }), cx),
                        }
                    });
                },
            ));
        }
        if is_file && let Some(up) = place.up().filter(|_| !place.inner.is_empty()) {
            let (of, file) = (place.clone(), name.to_owned());
            all.push(self.button(
                "Remove",
                icons::TRASH,
                "Take it out of what it is in",
                cx,
                move |this, _, cx| match is_package(&up) {
                    true => this.repack(up.path.clone(), None, Some(file.clone()), cx),
                    false => {
                        this.edit_record(of.clone(), "removeRecord", json!({}), cx);
                        this.choose(None, cx);
                    }
                },
            ));
        }
        buttons(all)
    }

    /// Writes a package with a file more or less. It is not an edit that can be undone, so it is not mixed with those.
    fn repack(
        &mut self,
        package: PathBuf,
        add: Option<PathBuf>,
        remove: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.is_dirty(cx) {
            let text = "Save the edits first: a package's own files are added and removed in the file at once.";
            return notifications::info(cx, text);
        }
        match places::repack(&package, add.as_deref(), remove.as_deref(), &package) {
            Ok(done) => {
                let text = format!("{done}. The package as it was is beside it, as .bak.");
                notifications::info(cx, text);
                self.choose(None, cx);
                self.read_again(cx);
            }
            Err(e) => notifications::error(cx, e, CHANNEL),
        }
    }

    // ── What can be changed ──────────────────────────────────────────────────

    /// Makes an edit of the kind the chosen record takes.
    fn change(&self, place: &Place, cx: &mut Context<Self>) -> fx::Edit {
        let (weak, place) = (cx.entity().downgrade(), place.clone());
        Rc::new(move |edit, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.edit_record(place.clone(), "editRecord", json!({ "edit": edit }), cx)
            });
        })
    }

    fn edits(
        &mut self,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let change = self.change(place, cx);
        let of = place.clone();
        let weak = cx.entity().downgrade();
        // Edits of the package rather than of the record.
        let edit: fx::Edit = Rc::new(move |op, cx| {
            let _ = weak.update(cx, |this, cx| this.edit(&of, op, cx));
        });
        let mut out = Vec::new();
        let Some(shown) = &self.shown else { return out };
        let key = format!("{}/{:?}", place.path.display(), place.inner);
        let line = |t: &str| {
            page::muted(t.to_owned())
                .text_size(px(12.))
                .into_any_element()
        };
        if let Show::Palette {
            archive,
            id,
            colors,
        } = &shown.show
        {
            let on = self.at.unwrap_or(0).min(255);
            let weak = cx.entity().downgrade();
            let pick = move |i, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| {
                    this.at = Some(i);
                    cx.notify();
                });
            };
            let edit = move |op, cx: &mut App| edit(op, cx);
            let (fields, of) = (&mut self.fields, (archive.as_str(), *id));
            let part = palette(fields, of, colors, on, pick, edit, window, cx);
            out.push(section("Colours").child(part).into_any_element());
            return out;
        }
        if shown.look.kind == Kind::Screen || shown.look.kind == Kind::Icon {
            let of = place.clone();
            out.push(buttons([self.button(
                "Replace the Picture…",
                icons::PREVIEW,
                "A picture of yours, brought to the size it has",
                cx,
                move |this, window, cx| {
                    let of = of.clone();
                    this.with_file(
                        "Replace the Picture With",
                        &picture_types(),
                        window,
                        cx,
                        |this, path, cx| {
                            let edit = json!({ "kind": "picture", "imagePath": path });
                            this.edit_record(of, "editRecord", json!({ "edit": edit }), cx)
                        },
                    );
                },
            )]));
        }
        if let Some(text) = &shown.text {
            // Files keep the line ends they had.
            let ends = shown.text_of().is_some_and(|t| t.contains("\r\n"));
            let text = text.clone();
            let button = page::tool(
                "asset-text",
                icons::CHECK,
                Some("Use This Text".into()),
                true,
                false,
            );
            let button = tip(button, "Make the change; Save writes it to the file");
            out.push(buttons([button
                .on_click(move |_, _, cx| {
                    let mut new = text.read(cx).value().to_string();
                    if ends {
                        new = new.replace("\r\n", "\n").replace('\n', "\r\n");
                    }
                    change(json!({ "kind": "text", "text": new }), cx)
                })
                .into_any_element()]));
            return out;
        }
        let fields = &mut self.fields;
        match (&shown.look.view, self.at) {
            (View::Title(t), _) => {
                let mut s = section("On the Memory Card");
                for (i, (key_of, label)) in [
                    ("lines", "First line"),
                    ("lines", "Second line"),
                    ("icons", "Icon"),
                    ("icons", "While copying"),
                    ("icons", "While deleting"),
                ]
                .into_iter()
                .enumerate()
                {
                    let (all, k) = match i {
                        0 | 1 => (t.lines.to_vec(), i),
                        _ => (t.icons.to_vec(), i - 2),
                    };
                    let (change, now) = (change.clone(), all[k].clone());
                    let field =
                        fields.text(format!("{key}/{i}"), &now, window, cx, move |to, _, cx| {
                            let mut all = all.clone();
                            all[k] = to.to_owned();
                            change(json!({ "kind": "saveTitle", key_of: all }), cx)
                        });
                    s = s.child(labeled(label, field));
                }
                out.push(s.into_any_element());
            }
            (View::Table(_), None) => out.push(line("Choose a value to change it.")),
            (View::Table(r), Some(atom)) if atom < r.len() => {
                let mut s = section("Value");
                if r.is_list(atom) {
                    s = s.child(line(&format!("A list with {} items.", r.count(atom))));
                } else {
                    let set = change.clone();
                    let now = value_text(r, atom);
                    let field = fields.text(
                        format!("{key}/{atom}"),
                        &now,
                        window,
                        cx,
                        move |to, _, cx| {
                            set(json!({ "kind": "tableSet", "atom": atom, "value": to }), cx)
                        },
                    );
                    s = s.child(labeled(r.kind(atom).name(), field));
                }
                let (copy, gone) = (change.clone(), change);
                let button = |id: &'static str, glyph, name: &str| {
                    page::tool(id, glyph, Some(name.to_owned()), true, false)
                };
                let copy = tip(
                    button("asset-copy", icons::COPY, "Copy"),
                    "Another like it, at the end of its list",
                )
                .on_click(move |_, _, cx| {
                    copy(json!({ "kind": "tableDuplicate", "atom": atom }), cx)
                });
                let gone = tip(
                    button("asset-gone", icons::TRASH, "Remove"),
                    "Take it out of its list",
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.at = None;
                    gone(json!({ "kind": "tableRemove", "atom": atom }), cx)
                }));
                out.push(
                    s.child(buttons([copy.into_any_element(), gone.into_any_element()]))
                        .into_any_element(),
                );
            }
            (View::AiMaps(all), at) => {
                let i = at.unwrap_or(0);
                let Some(g) = all.get(i) else { return out };
                let mut s = section(g.name.clone());
                let set = change.clone();
                let field = fields.text(
                    format!("{key}/{i}/name"),
                    &g.name,
                    window,
                    cx,
                    move |to, _, cx| set(json!({ "kind": "aiMap", "map": i, "name": to }), cx),
                );
                s = s.child(labeled("Name", field));
                for (name, label, values) in [
                    ("min", "From", g.min.to_vec()),
                    ("max", "To", g.max.to_vec()),
                    ("scale", "Cell size", vec![g.scale_x, g.scale_z]),
                ] {
                    let each: Vec<_> = (0..values.len())
                        .map(|k| {
                            let (set, values) = (change.clone(), values.clone());
                            let id = format!("{key}/{i}/{name}/{k}");
                            fields.number(id, values[k], window, cx, move |to, _, cx| {
                                let mut values = values.clone();
                                values[k] = to;
                                set(json!({ "kind": "aiMap", "map": i, name: values }), cx)
                            })
                        })
                        .collect();
                    s = s.child(labeled(label, row(each)));
                }
                out.push(s.into_any_element());
                out.push(line(
                    "Its starts and waypoints are moved in the Map Editor.",
                ));
            }
            (View::Nodes(_), None) => out.push(line("Choose a node to change it.")),
            (View::Nodes(all), Some(i)) => {
                let Some(n) = all.get(i) else { return out };
                let record = n.params;
                let mut s = section(n.name.clone());
                if let Some((record, name)) = &n.reference {
                    let (set, record) = (change.clone(), *record);
                    let field = fields.text(
                        format!("{key}/{i}/model"),
                        name,
                        window,
                        cx,
                        move |to, _, cx| {
                            set(
                                json!({ "kind": "modelName", "record": record, "name": to }),
                                cx,
                            )
                        },
                    );
                    s = s.child(labeled("Places", field));
                }
                // The node's axes and place, a row each.
                for (r, label) in ["X axis", "Y axis", "Z axis", "Position"]
                    .into_iter()
                    .enumerate()
                {
                    let each: Vec<_> = (0..3)
                        .map(|k| {
                            let (set, m, at) = (change.clone(), n.matrix, r * 4 + k);
                            fields.number(
                                format!("{key}/{i}/m{at}"),
                                m[at],
                                window,
                                cx,
                                move |to, _, cx| {
                                    let mut m = m;
                                    m[at] = to;
                                    set(
                                        json!({ "kind": "node", "record": record, "matrix": m }),
                                        cx,
                                    )
                                },
                            )
                        })
                        .collect();
                    s = s.child(labeled(label, row(each)));
                }
                for (name, label, values) in [("min", "Box from", n.min), ("max", "Box to", n.max)]
                {
                    let each: Vec<_> = (0..3)
                        .map(|k| {
                            let set = change.clone();
                            let id = format!("{key}/{i}/{name}/{k}");
                            fields.number(id, values[k], window, cx, move |to, _, cx| {
                                let mut values = values;
                                values[k] = to;
                                set(
                                    json!({ "kind": "node", "record": record, name: values }),
                                    cx,
                                )
                            })
                        })
                        .collect();
                    s = s.child(labeled(label, row(each)));
                }
                for (name, label, now) in [
                    ("kindWord", "Kind", n.kind.to_string()),
                    ("flags", "Flags", format!("{:#x}", n.flags)),
                ] {
                    let set = change.clone();
                    let field = fields.text(
                        format!("{key}/{i}/{name}"),
                        &now,
                        window,
                        cx,
                        move |to, _, cx| match whole(to) {
                            Some(v) => {
                                set(json!({ "kind": "node", "record": record, name: v }), cx)
                            }
                            None => notifications::info(cx, format!("{to} is not a whole number.")),
                        },
                    );
                    s = s.child(labeled(label, field));
                }
                out.push(s.into_any_element());
            }
            (View::Clutter(_), None) => out.push(line("Choose one to change it.")),
            (View::Clutter(all), Some(i)) => {
                let Some(c) = all.get(i) else { return out };
                let mut s = section(c.model.clone());
                let at = matrix::position_of(&c.matrix);
                let each: Vec<_> = (0..3)
                    .map(|k| {
                        let set = edit.clone();
                        fields.number(format!("{key}/{i}/p{k}"), at[k], window, cx, move |to, _, cx| {
                            let mut at = at;
                            at[k] = to;
                            set(json!({ "op": "moveClutter", "clutterIndex": i, "position": at }), cx)
                        })
                    })
                    .collect();
                s = s.child(labeled("Position", row(each)));
                for (name, label, now) in [
                    ("yaw", "Turn", matrix::yaw_of(&c.matrix)),
                    ("scale", "Scale", matrix::scale_of(&c.matrix)),
                ] {
                    let set = edit.clone();
                    let field = fields.number(
                        format!("{key}/{i}/{name}"),
                        now,
                        window,
                        cx,
                        move |to, _, cx| {
                            set(
                                json!({ "op": "moveClutter", "clutterIndex": i, name: to }),
                                cx,
                            )
                        },
                    );
                    s = s.child(labeled(label, field));
                }
                let Placement { model, .. } = c.clone();
                let (more, gone) = (edit.clone(), edit);
                let button = |id: &'static str, glyph, name: &str| {
                    page::tool(id, glyph, Some(name.to_owned()), true, false)
                };
                let more = tip(
                    button("asset-copy", icons::COPY, "Copy"),
                    "Another, a little beside it",
                )
                .on_click(move |_, _, cx| {
                    let to = [at[0] + 2., at[1], at[2]];
                    more(
                        json!({ "op": "addClutter", "model": model, "position": to }),
                        cx,
                    )
                });
                let gone = tip(
                    button("asset-gone", icons::TRASH, "Remove"),
                    "Take it off the map",
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.at = None;
                    gone(json!({ "op": "deleteClutter", "clutterIndex": i }), cx)
                }));
                out.push(
                    s.child(buttons([more.into_any_element(), gone.into_any_element()]))
                        .into_any_element(),
                );
            }
            (View::Effects(_), None) => {
                out.push(line("Choose an effect to see and change what it does."))
            }
            (View::Effects(all), Some(i)) => {
                let Some(e) = all.get(i) else { return out };
                let mut s = section(e.name.clone());
                if !e.starts().is_empty() {
                    s = s.child(line(&format!("Starts {}", e.starts().join(", "))));
                }
                for t in &e.tracks {
                    s = s.child(line(&format!("On {}", t.target)));
                    for i in &t.instructions {
                        s = s.child(fx::instruction(fields, &e.name, i, &edit, window, cx));
                    }
                }
                out.push(s.into_any_element());
            }
            (View::Bank(..), _) => {
                let weak = cx.entity().downgrade();
                let field = fields.number(
                    format!("{key}/rate"),
                    self.rate as f32,
                    window,
                    cx,
                    move |to, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.rate = to.clamp(4000., 96000.) as u32;
                            cx.notify();
                        });
                    },
                );
                out.push(labeled("Rate", field).into_any_element());
                out.push(line("A bank does not say how fast its sounds are."));
            }
            (View::Bytes(..), _) => {
                let field =
                    fields.text(format!("{key}/patch"), "", window, cx, move |to, _, cx| {
                        let (at, hex) = to.split_once(':').unwrap_or(("", ""));
                        let at = u64::from_str_radix(at.trim().trim_start_matches("0x"), 16);
                        match at {
                            Ok(at) => change(
                                json!({ "kind": "bytes", "offset": at, "hex": hex.trim() }),
                                cx,
                            ),
                            Err(_) => notifications::info(
                                cx,
                                "Type where and what, in hex: 1A0: FF 00 3C",
                            ),
                        }
                    });
                let s = section("Patch").child(field);
                out.push(
                    s.child(line("Where and what, in hex: 1A0: FF 00 3C"))
                        .into_any_element(),
                );
            }
            _ => {}
        }
        out
    }
}

/// A whole number, also one in hex after `0x`.
fn whole(text: &str) -> Option<u32> {
    let text = text.trim();
    match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}
