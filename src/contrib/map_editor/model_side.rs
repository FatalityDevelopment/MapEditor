//! The panels on the right of a model: what is selected of it, its textures and their colours, the brushes, the model
//! as a whole, and the edits made.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use gpui_kit::{
    AnyElement, App, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    RenderImage, SharedString, StatefulInteractiveElement, Styled, Window, div, img,
    prelude::FluentBuilder, px, rgb,
};
use map_editor::{
    matrix::{IDENTITY, Matrix, about},
    models, picture,
    sculpt::{Level, Paint},
    weights::Way,
    zipper::texture::{Palette, Texture},
};
use serde_json::{Value, json};

use super::{
    fields::{Fields, choice, labeled, number, panel, row, section, tabs, tick, tip},
    maps::Map,
    model_page::{Beside, ModelPage, obj_types, picture_types},
    model_view::{Does, ModelView},
    screen::{self, Viewed},
    side::{clickable, history},
    viewport::CHANNEL,
};
use crate::{
    base::icons::{self, Glyph},
    platform::{dialogs, notifications},
    workbench::page,
};

/// A texture's picture in the panel.
#[derive(Default)]
pub struct Thumb {
    of: Option<(u64, String)>,
    read: Option<Texture>,
    image: Option<Arc<RenderImage>>,
    palette: Option<(String, u32, [[u8; 4]; 256])>,
    /// The colour of the palette that is changed.
    color: usize,
}

/// What is typed into the panels, until it is used.
pub struct Forms {
    distance: f32,
    inset: f32,
    turn: f32,
    size: f32,
    simplify: f32,
    tile: f32,
    replace: bool,
    shade: f32,
    light: f32,
    levels: usize,
    round: f32,
    /// The frame and the material that are changed.
    frame: usize,
    material: usize,
}

impl Default for Forms {
    fn default() -> Self {
        Self {
            distance: 0.5,
            inset: 0.8,
            turn: 90.,
            size: 2.,
            simplify: 1.,
            tile: 0.,
            replace: false,
            shade: 0.6,
            light: 0.5,
            levels: 1,
            round: 0.75,
            frame: 0,
            material: 0,
        }
    }
}

impl Forms {
    /// How an OBJ is softened.
    pub fn rounding(&self) -> Value {
        json!({ "levels": self.levels, "strength": self.round })
    }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn color(text: &str) -> Option<[u8; 3]> {
    let digits = text.trim().trim_start_matches('#');
    let v = (digits.len() == 6).then(|| u32::from_str_radix(digits, 16).ok())??;
    Some([v >> 16, v >> 8, v].map(|c| c as u8))
}

fn swatch([r, g, b]: [u8; 3], side: f32) -> Div {
    let c = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    div().size(px(side)).flex_none().bg(rgb(c))
}

/// A palette's colours, of which `on` can be changed: `pick` gets the place of another, `edit` the edit to make.
#[allow(clippy::too_many_arguments)]
pub fn palette(
    fields: &mut Fields,
    (archive, id): (&str, u32),
    colors: &Palette,
    on: usize,
    pick: impl Fn(usize, &mut App) + 'static,
    edit: impl Fn(Value, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let pick = Rc::new(pick);
    let cells = colors.iter().enumerate().map(|(i, [r, g, b, _])| {
        let pick = pick.clone();
        swatch([*r, *g, *b], 14.)
            .id(("palette-color", i))
            .when(i == on, |d| d.border_1().border_color(rgb(0xffffff)))
            .on_click(move |_, _, cx| pick(i, cx))
    });
    let grid = div().flex().flex_wrap().w(px(16. * 14.)).children(cells);
    let [r, g, b, a] = colors[on];
    let (archive, colors) = (archive.to_owned(), *colors);
    let set = Rc::new(move |to: [u8; 4], cx: &mut App| {
        let mut colors = colors.map(|c| c.to_vec());
        colors[on] = to.to_vec();
        let op = json!({
            "op": "setPalette", "archive": archive, "id": id, "colors": colors.to_vec(),
        });
        edit(op, cx);
    });
    let (set_color, set_alpha) = (set.clone(), set);
    let key = format!("palette/{id}/{on}");
    let field = fields.text(key.clone(), &hex([r, g, b]), window, cx, move |t, _, cx| {
        if let Some([r, g, b]) = color(t) {
            set_color([r, g, b, a], cx);
        }
    });
    let alpha = fields.number(key + "/a", f32::from(a), window, cx, move |v, _, cx| {
        set_alpha([r, g, b, v.clamp(0., 255.) as u8], cx)
    });
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(grid)
        .child(labeled(format!("Colour {on}"), field))
        .child(labeled("Opacity", alpha))
}

/// Buttons that go to the next line when they do not fit.
pub fn buttons(all: impl IntoIterator<Item = AnyElement>) -> AnyElement {
    let d = div().flex().flex_wrap().gap(px(4.));
    d.children(all).into_any_element()
}

type With = fn(&mut ModelPage, &mut Window, &mut Context<ModelPage>);

/// Scales about a place.
pub fn scaled(at: [f32; 3], by: [f32; 3]) -> Matrix {
    let mut m = IDENTITY;
    for k in 0..3 {
        m[k * 5] = by[k];
    }
    about(at, &m)
}

fn moved(by: [f32; 3]) -> Matrix {
    let mut m = IDENTITY;
    m[12..15].copy_from_slice(&by);
    m
}

impl ModelPage {
    pub fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view, _) = self.open.clone()?;
        self.fields.begin();
        let weak = cx.entity().downgrade();
        let all = [
            (Beside::Item, "Item"),
            (Beside::Texture, "Texture"),
            (Beside::Paint, "Paint"),
            (Beside::Model, "Model"),
            (Beside::History, "History"),
        ];
        let tabs = tabs(&all, self.beside, move |to, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.beside = to;
                cx.notify();
            });
        });
        let body = match self.beside {
            Beside::History => history(&map, cx),
            Beside::Texture => self.texture_panel(&map, window, cx),
            _ if view.read(cx).work.is_none() => {
                vec![page::muted("Open a model from the list.").into_any_element()]
            }
            Beside::Item => self.item_panel(&view, window, cx),
            Beside::Paint => self.paint_panel(&view, window, cx),
            Beside::Model => self.model_panel(&map, &view, window, cx),
        };
        Some(panel("model-side", tabs, body).into_any_element())
    }

    fn button(
        &self,
        name: &'static str,
        glyph: Glyph,
        about: &'static str,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id = SharedString::from(format!("model-do-{name}"));
        let button = page::tool(id, glyph, Some(name.into()), true, false);
        tip(button, about)
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
            .into_any_element()
    }

    /// A number of the page's own.
    fn form(
        &mut self,
        label: &'static str,
        of: fn(&mut Forms) -> &mut f32,
        [low, high]: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let weak = cx.entity().downgrade();
        let value = *of(&mut self.forms);
        let key = format!("form/{label}");
        let field = self.fields.number(key, value, window, cx, move |v, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                *of(&mut this.forms) = v.clamp(low, high);
                cx.notify();
            });
        });
        labeled(label, field).into_any_element()
    }

    /// A number of the view's.
    fn setting(
        &mut self,
        label: &'static str,
        view: &Entity<ModelView>,
        of: fn(&mut ModelView) -> &mut f32,
        [low, high]: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = view.update(cx, |v, _| *of(v));
        let view = view.clone();
        let key = format!("setting/{label}");
        let field = self.fields.number(key, value, window, cx, move |v, _, cx| {
            view.update(cx, |w, cx| {
                *of(w) = v.clamp(low, high);
                w.redraw(cx);
            })
        });
        labeled(label, field).into_any_element()
    }

    // ── What is selected ─────────────────────────────────────────────────────

    fn item_panel(
        &mut self,
        view: &Entity<ModelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let (Some(work), Some(at)) = (v.work.clone(), v.middle()) else {
            let text = "Nothing is selected. 1 to 5 choose what a click takes: the model, a drawing, a batch, \
                        vertices or faces.";
            return vec![page::muted(text).into_any_element()];
        };
        let (s, level) = (v.selected.clone(), v.level);
        let batches = v.batches();
        let mirror = v.mirror;
        let own: Vec<_> = work
            .chunks
            .iter()
            .filter(|c| batches.contains(&c.offset))
            .collect();
        let title = match (level, &own[..]) {
            (Level::Vertex, _) => format!("{} vertices", s.vertices.len()),
            (Level::Face, _) => format!("{} faces", s.faces.len()),
            (_, [one]) => format!("{}, a batch", one.visual),
            (_, many) => format!("{} batches", many.len()),
        };
        let mut out = vec![page::section_title(title).into_any_element()];
        if let [one] = &own[..] {
            let text = format!(
                "{} vertices, {} triangles, drawn with {}{}",
                one.positions.len(),
                one.triangles.len(),
                one.texture.as_deref().unwrap_or("no texture"),
                if one.colors.is_some() {
                    ", with colours of its own"
                } else {
                    ""
                },
            );
            out.push(page::muted(text).into_any_element());
        }
        let place = [0, 1, 2].map(|k| {
            let view = view.clone();
            let key = format!("item/{k}");
            self.fields.number(key, at[k], window, cx, move |v, _, cx| {
                let mut by = [0.; 3];
                by[k] = v - at[k];
                view.update(cx, |w, cx| w.change(&moved(by), "Move", cx));
            })
        });
        out.push(labeled("X, Y, Z", row(place)).into_any_element());
        let view_of = view.clone();
        let size = self
            .fields
            .number("item/size", 1., window, cx, move |v, _, cx| {
                if v > 0. {
                    view_of.update(cx, |w, cx| w.change(&scaled(at, [v; 3]), "Scale", cx));
                }
            });
        out.push(labeled("Scale by", size).into_any_element());
        out.push(self.form("Turn by", |f| &mut f.turn, [-360., 360.], window, cx));
        let turn = |k: usize| {
            move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                let (sin, cos) = this.forms.turn.to_radians().sin_cos();
                let (a, b) = ((k + 1) % 3, (k + 2) % 3);
                let mut m = IDENTITY;
                (m[a * 5], m[a * 4 + b], m[b * 4 + a], m[b * 5]) = (cos, sin, -sin, cos);
                this.with_view(cx, |v, cx| v.change(&about(at, &m), "Turn", cx));
            }
        };
        let r = icons::REFRESH;
        out.push(buttons([
            self.button(
                "Turn X",
                r,
                "Round the X axis, by the angle above",
                cx,
                turn(0),
            ),
            self.button(
                "Turn Y",
                r,
                "Round the Y axis, by the angle above",
                cx,
                turn(1),
            ),
            self.button(
                "Turn Z",
                r,
                "Round the Z axis, by the angle above",
                cx,
                turn(2),
            ),
        ]));
        let flip = |k: usize| {
            move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                let mut by = [1.; 3];
                by[k] = -1.;
                this.with_view(cx, |v, cx| v.change(&scaled(at, by), "Mirror", cx));
            }
        };
        let m = icons::ARROW_SWAP;
        out.push(buttons([
            self.button(
                "Mirror X",
                m,
                "Left for right, about its middle",
                cx,
                flip(0),
            ),
            self.button("Mirror Y", m, "Up for down, about its middle", cx, flip(1)),
            self.button(
                "Mirror Z",
                m,
                "Front for back, about its middle",
                cx,
                flip(2),
            ),
        ]));
        out.push(buttons([
            self.button(
                "Centre",
                icons::TARGET,
                "Its middle over the model's origin",
                cx,
                move |this, _, cx| {
                    let m = moved([-at[0], 0., -at[2]]);
                    this.with_view(cx, |v, cx| v.change(&m, "Centre", cx));
                },
            ),
            self.button(
                "To Floor",
                icons::ARROW_RIGHT,
                "Its lowest point at 0",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| {
                        let Some(work) = v.work.clone() else { return };
                        if let Some([low, _]) = work.bounds(&work.vertices(&v.selected)) {
                            v.change(&moved([0., -low[1], 0.]), "Drop", cx);
                        }
                    });
                },
            ),
            self.button(
                "Snap to Grid",
                icons::GRIPPER,
                "Every selected vertex to the grid's nearest place",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| v.snap_to_grid(cx));
                },
            ),
        ]));

        let mut how = section("How it changes").child(self.setting(
            "Soft radius",
            view,
            |v| &mut v.soft,
            [0., 10_000.],
            window,
            cx,
        ));
        how = how.child(self.setting("Grid", view, |v| &mut v.grid, [0.01, 100.], window, cx));
        let w = view.clone();
        how = how.child(tick(
            "model-mirror",
            "The same on the other side of X",
            mirror,
            {
                move |on, _, cx| {
                    w.update(cx, |v, cx| {
                        v.mirror = on;
                        cx.notify();
                    })
                }
            },
        ));
        out.push(how.into_any_element());

        let mut faces = section("Faces")
            .child(self.form("Distance", |f| &mut f.distance, [-1000., 1000.], window, cx))
            .child(self.form("Inset to", |f| &mut f.inset, [0.05, 0.99], window, cx));
        let face = |op: &'static str| {
            move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                let far = (op == "extrudeFaces").then_some(this.forms.distance);
                this.with_view(cx, |v, cx| v.face_edit(op, far, cx));
            }
        };
        faces = faces.child(buttons([
            self.button(
                "Extrude",
                icons::ARROW_UP,
                "Pull the faces out by the distance, with walls",
                cx,
                face("extrudeFaces"),
            ),
            self.button(
                "Inset",
                icons::SCREEN_NORMAL,
                "Smaller faces inside these",
                cx,
                {
                    |this, _, cx| {
                        let to = this.forms.inset;
                        this.with_view(cx, |v, cx| v.inset(to, cx));
                    }
                },
            ),
            self.button(
                "Duplicate",
                icons::COPY,
                "Another of each face (Ctrl+D)",
                cx,
                face("duplicateFaces"),
            ),
            self.button(
                "Delete",
                icons::TRASH,
                "Delete the faces (Delete)",
                cx,
                face("deleteFaces"),
            ),
            self.button(
                "Flip",
                icons::ARROW_SWAP,
                "Turn the batches inside out",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| {
                        let op = json!({ "op": "flipFaces", "chunks": v.batches() });
                        v.edit(op, cx);
                    });
                },
            ),
            self.button(
                "Hide",
                icons::EYE_CLOSED,
                "Hide the batches here (H)",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| v.hide_selected(false, cx));
                },
            ),
        ]));
        out.push(faces.into_any_element());
        out
    }

    // ── Textures ─────────────────────────────────────────────────────────────

    /// The texture the panel is of: the one picked from the list, else the selection's.
    pub fn shown_texture(&self, cx: &App) -> Option<String> {
        if self.texture.is_some() {
            return self.texture.clone();
        }
        let v = self.open.as_ref()?.1.read(cx);
        let work = v.work.as_ref()?;
        let first = work.vertices(&v.selected).first().map_or(0, |of| of.0);
        work.chunks.get(first)?.texture.clone()
    }

    /// The textures the selected batches, or all, are drawn with.
    fn used(&self, cx: &App) -> Vec<String> {
        let Some((_, view, _)) = &self.open else {
            return Vec::new();
        };
        let v = view.read(cx);
        let batches = v.batches();
        let mut out: Vec<String> = v
            .work
            .iter()
            .flat_map(|w| &w.chunks)
            .filter(|c| batches.is_empty() || batches.contains(&c.offset))
            .filter_map(|c| c.texture.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn space(&self, cx: &App) -> Option<String> {
        let v = self.open.as_ref()?.1.read(cx);
        let p = v.package(cx);
        let m = v.model.as_ref()?.find(p)?;
        p.texture_namespace(&m.namespace).map(str::to_owned)
    }

    fn read_thumb(&mut self, name: &str, revision: u64, cx: &mut Context<Self>) {
        let of = (revision, name.to_owned());
        if self.thumb.of.as_ref() == Some(&of) {
            return;
        }
        let Some((map, ..)) = &self.open else { return };
        let p = &map.read(cx).session.package;
        let space = self.space(cx);
        let read = p.texture(name, space.as_deref()).ok();
        let palette = read.as_ref().and_then(|(t, ns)| {
            let id = t.header.palette?;
            let files = p.files().iter();
            let own = files.filter(|f| f.namespace == *ns || f.namespace == "COMMON");
            own.map(|f| f.name.clone())
                .find_map(|f| Some((f.clone(), id, models::palette(p, &f, id).ok()?)))
        });
        let read = read.map(|r| r.0);
        let image = read.as_ref().and_then(|t| {
            let mut data = t.rgba.clone();
            data.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|c| c.swap(0, 2));
            screen::image_of([t.header.width, t.header.height], data)
        });
        if let Some(old) = std::mem::replace(&mut self.thumb.image, image) {
            cx.drop_image(old, None);
        }
        self.thumb.read = read;
        self.thumb.palette = palette;
        self.thumb.of = Some(of);
    }

    fn texture_panel(
        &mut self,
        map: &Entity<Map>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let name = self.shown_texture(cx);
        if let Some(name) = &name {
            self.read_thumb(name, map.read(cx).session.revision, cx);
            out.push(page::section_title(name.clone()).into_any_element());
            match &self.thumb.read {
                Some(t) => {
                    let h = &t.header;
                    let mut text = format!("{} × {}, {} bits", h.width, h.height, h.bits());
                    if let Some(id) = h.palette {
                        text += &format!(", palette {id}");
                    }
                    if !t.palette_found {
                        text += ", which is missing";
                    }
                    if t.transparent {
                        text += ", see-through in places";
                    }
                    out.push(page::muted(text).into_any_element());
                }
                None => {
                    let text = "The package does not have this texture.";
                    out.push(page::problem(text).into_any_element());
                }
            }
            if let (Some(i), Some(t)) = (&self.thumb.image, &self.thumb.read) {
                let [w, h] = [t.header.width, t.header.height].map(|v| v as f32);
                let by = 240. / w.max(h);
                let picture = img(i.clone()).w(px(w * by)).h(px(h * by));
                out.push(picture.into_any_element());
            }
            let missing = self.thumb.read.is_none();
            let used = self.used(cx);
            let mut all = Vec::new();
            if !missing && !used.contains(name) {
                all.push(self.button(
                    "Use It",
                    icons::CHECK,
                    "Draw the selected batches' textures with this one",
                    cx,
                    |this, window, cx| this.use_texture(window, cx),
                ));
            }
            if used.contains(name) {
                all.push(self.button(
                    "Draw With Another…",
                    icons::ARROW_SWAP,
                    "Another of the package's textures in its place, on this model",
                    cx,
                    |this, window, cx| this.retexture(window, cx),
                ));
            }
            if !missing {
                all.push(self.button(
                    "Replace…",
                    icons::EDIT,
                    "A picture of yours in its place, wherever it is used",
                    cx,
                    |this, window, cx| this.replace_picture(window, cx),
                ));
                all.push(self.button(
                    "Export PNG…",
                    icons::SAVE,
                    "Write it to a picture",
                    cx,
                    |this, window, cx| this.export_png(window, cx),
                ));
            }
            out.push(buttons(all));
            out.extend(self.palette_part(window, cx));
        } else {
            let text = "Select part of the model, or a texture in the list.";
            out.push(page::muted(text).into_any_element());
        }
        let new: [(&'static str, Glyph, &'static str, With); 2] = [
            (
                "New From a Picture…",
                icons::ADD,
                "A new texture made of a picture of yours",
                |this, window, cx| this.add_texture(window, cx),
            ),
            (
                "Import…",
                icons::PACKAGE,
                "A texture of another package",
                |this, window, cx| this.import_texture(window, cx),
            ),
        ];
        let new = new.map(|(name, glyph, about, f)| self.button(name, glyph, about, cx, f));
        out.push(section("Add").child(buttons(new)).into_any_element());
        out
    }

    fn palette_part(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (archive, id, colors) = self.thumb.palette.clone()?;
        let on = self.thumb.color;
        let (pick, set) = (cx.entity().downgrade(), cx.entity().downgrade());
        let pick = move |i, cx: &mut App| {
            let _ = pick.update(cx, |this, cx| {
                this.thumb.color = i;
                cx.notify();
            });
        };
        let edit = move |op: Value, cx: &mut App| {
            let _ = set.update(cx, |this, cx| {
                this.with_view(cx, |v, cx| v.do_edit(&op, cx));
            });
        };
        let of = (archive.as_str(), id);
        let grid = palette(&mut self.fields, of, &colors, on, pick, edit, window, cx);
        let from = self.button(
            "From a Picture…",
            icons::PREVIEW,
            "The 256 colours that suit a picture best",
            cx,
            |this, window, cx| this.palette_from(window, cx),
        );
        Some(
            section(format!("Palette {id}"))
                .child(page::muted(
                    "Every texture drawn with it changes with its colours.",
                ))
                .child(grid)
                .child(buttons([from]))
                .into_any_element(),
        )
    }

    fn textures(&self, cx: &App) -> Vec<(String, String)> {
        let Some((map, ..)) = &self.open else {
            return Vec::new();
        };
        // Several files can have one of the same name.
        let p = &map.read(cx).session.package;
        let of = self.open.as_ref().and_then(|o| o.1.read(cx).model.clone());
        let all: BTreeMap<String, String> = p
            .textures_for(of.as_ref().and_then(|n| n.find(p)))
            .into_iter()
            .map(|t| {
                let size = t.header.map(|h| format!("{} × {}", h.width, h.height));
                (t.name, size.unwrap_or_default())
            })
            .collect();
        all.into_iter().collect()
    }

    /// Draws the model with one texture where it had another.
    fn swap(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        self.texture = None;
        let op = json!({ "op": "retexture", "from": from, "to": to });
        self.with_view(cx, |v, cx| v.edit(op, cx));
    }

    fn use_texture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(to), used) = (self.shown_texture(cx), self.used(cx)) else {
            return;
        };
        match &used[..] {
            [] => notifications::info(cx, "Open a model to use it on."),
            [one] => self.swap(one.clone(), to, cx),
            _ => {
                let weak = cx.entity().downgrade();
                let rows = used.iter().map(|n| (n.clone(), String::new())).collect();
                super::choose("In place of", rows, window, cx, move |i, _, cx| {
                    let _ = weak.update(cx, |t, cx| t.swap(used[i].clone(), to.clone(), cx));
                });
            }
        }
    }

    fn retexture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.shown_texture(cx) else {
            return;
        };
        let all = self.textures(cx);
        let weak = cx.entity().downgrade();
        super::choose("Draw it with", all.clone(), window, cx, move |i, _, cx| {
            let to = all[i].0.clone();
            let _ = weak.update(cx, |this, cx| this.swap(from.clone(), to, cx));
        });
    }

    fn replace_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(name), types) = (self.shown_texture(cx), picture_types()) else {
            return;
        };
        self.with_file(
            "Replace the Texture With",
            &types,
            window,
            cx,
            move |this, path, _, cx| match picture::Picture::open(&path) {
                Ok(p) => {
                    this.with_view(cx, |v, cx| v.replace_texture(&name, &p, "Replace", cx));
                }
                Err(e) => notifications::error(cx, e, CHANNEL),
            },
        );
    }

    fn add_texture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let types = picture_types();
        self.with_file(
            "New Texture From",
            &types,
            window,
            cx,
            |this, path, window, cx| {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                let (name, space) = (stem.to_lowercase(), this.space(cx));
                let weak = cx.entity().downgrade();
                let add = move |name: String, _: &mut Window, cx: &mut App| {
                    let op = json!({
                        "op": "addTexture", "name": name, "imagePath": path, "namespace": space,
                    });
                    let _ = weak.update(cx, |this, cx| {
                        let made = this.with_view(cx, |v, cx| v.do_edit(&op, cx)).flatten();
                        if let Some(name) = made.as_ref().and_then(|a| a["name"].as_str()) {
                            this.texture = Some(name.to_owned());
                        }
                        cx.notify();
                    });
                };
                crate::workbench::quick_input::prompt_with(
                    "The texture's name",
                    name,
                    add,
                    window,
                    cx,
                );
            },
        );
    }

    fn import_texture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let types = super::package_types();
        self.with_file("Import a Texture From", &types, window, cx, |this, path, window, cx| {
            let from = match map_editor::zipper::package::Package::open(&path) {
                Ok(p) => p,
                Err(e) => return notifications::error(cx, e, CHANNEL),
            };
            let all: Vec<(String, String)> = from
                .texture_list()
                .into_iter()
                .map(|t| (t.name, t.namespace))
                .collect();
            let (weak, space) = (cx.entity().downgrade(), this.space(cx));
            super::choose("The texture to import", all.clone(), window, cx, move |i, _, cx| {
                let (name, own) = &all[i];
                let op = json!({
                    "op": "importTexture", "source": path, "name": name, "sourceNamespace": own,
                    "namespace": space,
                });
                let _ = weak.update(cx, |this, cx| {
                    let made = this.with_view(cx, |v, cx| v.do_edit(&op, cx)).flatten();
                    if let Some(name) = made.as_ref().and_then(|a| a["name"].as_str()) {
                        this.texture = Some(name.to_owned());
                    }
                    cx.notify();
                });
            });
        });
    }

    fn palette_from(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((archive, id, _)) = self.thumb.palette.clone() else {
            return;
        };
        let types = picture_types();
        self.with_file(
            "Take the Colours Of",
            &types,
            window,
            cx,
            move |this, path, _, cx| {
                let op = json!({
                    "op": "setPalette", "archive": archive, "id": id, "imagePath": path,
                });
                this.with_view(cx, |v, cx| v.do_edit(&op, cx));
            },
        );
    }

    fn export_png(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(name), Some(t)) = (self.shown_texture(cx), &self.thumb.read) else {
            return;
        };
        let made = picture::Picture::new(t.header.width, t.header.height, t.rgba.clone()).to_png();
        let dir = self.path.parent().map(Into::into).unwrap_or_default();
        let dir: std::path::PathBuf = dir;
        let types = [dialogs::FileType {
            name: "PNG picture".into(),
            extensions: vec!["png".into()],
        }];
        let file = format!("{name}.png");
        let picked = dialogs::save_file(window, cx, "Export the Texture To", &dir, &file, &types);
        cx.spawn(async move |_, cx| {
            let Some(to) = picked.await else { return };
            let done = made.and_then(|data| {
                std::fs::write(&to, data).map_err(|e| format!("{}: {e}", to.display()))
            });
            cx.update(|cx| match done {
                Ok(()) => notifications::info(cx, format!("Wrote {}.", to.display())),
                Err(e) => notifications::error(cx, e, CHANNEL),
            });
        })
        .detach();
    }

    // ── The brushes ──────────────────────────────────────────────────────────

    fn weights_section(
        &mut self,
        view: &Entity<ModelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let v = view.read(cx);
        let bones = v.skin_bones();
        let on = bones.iter().position(|b| b.0 == v.bone);
        let way = v.way;
        let names = bones.iter().map(|b| b.1.clone().into()).collect();
        let to = view.clone();
        let bone = choice("weights-bone", names, on, move |i, _, cx| {
            let bone = bones[i].0;
            to.update(cx, |v, cx| {
                v.bone = bone;
                v.set_does(Does::Weights, cx);
            })
        });
        let to = view.clone();
        let names = Way::ALL.iter().map(|w| w.1.into()).collect();
        let on = Way::ALL.iter().position(|w| w.0 == way);
        let ways = choice("weights-way", names, on, move |i, _, cx| {
            to.update(cx, |v, cx| {
                v.way = Way::ALL[i].0;
                v.redraw(cx);
            })
        });
        let mut s = section("What follows a bone (B)")
            .child(labeled("Bone", bone))
            .child(labeled("Brush", ways));
        if way == Way::To {
            s = s.child(self.setting("Weight", view, |v| &mut v.weight, [0., 1.], window, cx));
        }
        s.child(page::muted(
            "Red follows it fully, dark blue not at all. A vertex can only follow the bones its part has for it.",
        ))
        .into_any_element()
    }

    fn paint_panel(
        &mut self,
        view: &Entity<ModelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let (now, paint) = (v.brush.color, v.paint);
        let w = view.clone();
        let field = self
            .fields
            .text("paint/color", &hex(now), window, cx, move |t, _, cx| {
                if let Some(c) = color(t) {
                    w.update(cx, |v, cx| {
                        v.brush.color = c;
                        v.redraw(cx);
                    });
                }
            });
        const QUICK: [[u8; 3]; 12] = [
            [255, 255, 255],
            [160, 160, 160],
            [90, 90, 90],
            [20, 20, 20],
            [90, 60, 36],
            [150, 116, 72],
            [70, 84, 44],
            [120, 130, 80],
            [200, 60, 50],
            [214, 150, 50],
            [60, 90, 140],
            [36, 48, 70],
        ];
        let quick = QUICK.into_iter().enumerate().map(|(i, c)| {
            let w = view.clone();
            swatch(c, 18.)
                .id(("paint-quick", i))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    w.update(cx, |v, cx| {
                        v.brush.color = c;
                        v.redraw(cx);
                    })
                })
                .into_any_element()
        });
        let quick = buttons(quick);
        let mut out = vec![
            labeled(
                "Colour",
                div()
                    .flex()
                    .gap(px(4.))
                    .child(swatch(now, 22.))
                    .child(field),
            )
            .into_any_element(),
            quick,
            self.setting(
                "Radius",
                view,
                |v| &mut v.brush.radius,
                [0.01, 1000.],
                window,
                cx,
            ),
            self.setting(
                "Strength",
                view,
                |v| &mut v.brush.strength,
                [0.01, 1.],
                window,
                cx,
            ),
        ];

        if view.read(cx).does == Does::Weights {
            out.drain(..2);
            out.push(self.weights_section(view, window, cx));
            return out;
        }
        let mut colors = section("The model's colours (P)").child(page::muted(
            "They darken and tint the texture. Brightness 1 is as the texture is, 2 twice as bright.",
        ));
        colors =
            colors.child(self.setting("Brightness", view, |v| &mut v.lit, [0., 2.], window, cx));
        colors = colors.child(buttons([
            self.button(
                "Fill",
                icons::EDIT,
                "The selection, or all of it",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| v.fill(false, cx));
                },
            ),
            self.button(
                "Reset",
                icons::DISCARD,
                "To plain full brightness",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| v.fill(true, cx));
                },
            ),
        ]));
        colors = colors
            .child(self.form("Shade", |f| &mut f.shade, [0.05, 1.], window, cx))
            .child(self.form("Light", |f| &mut f.light, [0.05, 4.], window, cx))
            .child(buttons([
                self.button(
                    "Bake Shade",
                    icons::LAYERS,
                    "Darken the corners and folds light does not reach",
                    cx,
                    |this, _, cx| {
                        let much = this.forms.shade;
                        this.with_view(cx, |v, cx| {
                            let op = json!({
                                "op": "bakeOcclusion", "strength": much, "chunks": v.batches_or_all(),
                            });
                            v.edit(op, cx);
                        });
                    },
                ),
                self.button(
                    "Bake Light",
                    icons::LIGHTBULB,
                    "The map's light, as the game's own props have it",
                    cx,
                    |this, _, cx| {
                        let much = this.forms.light;
                        this.with_view(cx, |v, cx| {
                            let op = json!({
                                "op": "bakeLighting", "scale": much, "chunks": v.batches_or_all(),
                            });
                            v.edit(op, cx);
                        });
                    },
                ),
            ]));
        out.push(colors.into_any_element());

        let names: Vec<_> = Paint::ALL.iter().map(|p| p.1.into()).collect();
        let on = Paint::ALL.iter().position(|p| p.0 == paint);
        let w = view.clone();
        let kind = choice("paint-kind", names, on, move |i, _, cx| {
            w.update(cx, |v, cx| {
                v.paint = Paint::ALL[i].0;
                cx.notify();
            })
        });
        out.push(
            section("The texture (T)")
                .child(page::muted(
                    "Changes the texture itself, wherever it is used.",
                ))
                .child(labeled("Brush", kind))
                .into_any_element(),
        );
        out
    }

    // ── The model ────────────────────────────────────────────────────────────

    /// The frames and materials of a model of a game that has them; nothing for the others.
    fn parts_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<ModelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(model) = view.read(cx).model.clone() else {
            return Vec::new();
        };
        let session = &map.read(cx).session;
        let revision = session.revision;
        if !self
            .parts
            .as_ref()
            .is_some_and(|p| p.0 == revision && p.1 == model)
        {
            let p = &session.package;
            let own = p
                .guest
                .as_ref()
                .zip(model.find(p))
                .and_then(|(g, m)| g.parts(m));
            self.parts = Some((revision, model, own.unwrap_or_default()));
        }
        let parts = self.parts.as_ref().map(|p| p.2.clone()).unwrap_or_default();
        let list = |key: &str| parts[key].as_array().cloned().unwrap_or_default();
        let (frames, materials) = (list("frames"), list("materials"));
        let weak = cx.entity().downgrade();
        let pick = |of: fn(&mut Forms) -> &mut usize| {
            let weak = weak.clone();
            move |i: usize, _: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| {
                    *of(&mut this.forms) = i;
                    cx.notify();
                });
            }
        };
        let edit = |op: Value| {
            let view = view.clone();
            move |more: Value, cx: &mut App| {
                let mut op = op.clone();
                if let (Some(op), Value::Object(more)) = (op.as_object_mut(), more) {
                    op.extend(more);
                }
                view.update(cx, |v, cx| {
                    v.edit(op, cx);
                });
            }
        };
        let mut out = Vec::new();
        let at = self.forms.frame.min(frames.len().saturating_sub(1));
        if let Some(frame) = frames.get(at) {
            let names = frames.iter().map(|f| {
                let name = f["name"].as_str().filter(|n| !n.is_empty());
                name.map_or_else(|| format!("Frame {}", f["index"]), str::to_owned)
                    .into()
            });
            let place: [f32; 3] =
                serde_json::from_value(frame["position"].clone()).unwrap_or_default();
            let set = Rc::new(edit(json!({ "op": "moveFrame", "frame": frame["index"] })));
            let fields = [0, 1, 2].map(|k| {
                let set = set.clone();
                let key = format!("frame/{at}/{k}");
                self.fields
                    .number(key, place[k], window, cx, move |v, _, cx| {
                        let mut to = place;
                        to[k] = v;
                        set(json!({ "position": to }), cx);
                    })
            });
            let names = names.collect();
            out.push(
                section("Frames")
                    .child(page::muted(
                        "Where parts hang from their parents, in the game's space: Z is up.",
                    ))
                    .child(choice(
                        "model-frame",
                        names,
                        Some(at),
                        pick(|f| &mut f.frame),
                    ))
                    .child(labeled("X, Y, Z", row(fields)))
                    .into_any_element(),
            );
        }
        let at = self.forms.material.min(materials.len().saturating_sub(1));
        if let Some(one) = materials.get(at) {
            let names = materials.iter().map(|m| {
                let texture = m["texture"].as_str().unwrap_or("no texture");
                format!("{}.{} {texture}", m["geometry"], m["index"]).into()
            });
            let names = names.collect();
            let [r, g, b, a]: [u8; 4] =
                serde_json::from_value(one["color"].clone()).unwrap_or([255; 4]);
            let set = Rc::new(edit(json!({
                "op": "setMaterial", "geometry": one["geometry"], "material": one["index"],
            })));
            let (set_color, set_alpha) = (set.clone(), set.clone());
            let key = format!("material/{at}");
            let shade =
                self.fields
                    .text(key.clone(), &hex([r, g, b]), window, cx, move |t, _, cx| {
                        if let Some([r, g, b]) = color(t) {
                            set_color(json!({ "color": [r, g, b, a] }), cx);
                        }
                    });
            let alpha =
                self.fields
                    .number(key + "/a", f32::from(a), window, cx, move |v, _, cx| {
                        set_alpha(json!({ "color": [r, g, b, v.clamp(0., 255.) as u8] }), cx);
                    });
            let choices: Vec<String> = parts["textures"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| Some(t["name"].as_str()?.to_owned()))
                .collect();
            let now = one["texture"].as_str();
            let on = choices
                .iter()
                .position(|c| now.is_some_and(|n| n.eq_ignore_ascii_case(c)));
            let mut all = section("Materials")
                .child(choice(
                    "model-material",
                    names,
                    Some(at),
                    pick(|f| &mut f.material),
                ))
                .child(labeled("Colour", shade))
                .child(labeled("Opacity", alpha));
            if now.is_some() && !choices.is_empty() {
                let shown = choices.iter().map(|c| c.clone().into()).collect();
                let texture = choice("material-texture", shown, on, move |i, _, cx| {
                    set(json!({ "texture": choices[i] }), cx);
                });
                all = all.child(labeled("Texture", texture));
            }
            out.push(all.into_any_element());
        }
        out
    }

    fn model_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<ModelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let (Some(work), Some(model)) = (&v.work, &v.model) else {
            return Vec::new();
        };
        let kind = model
            .find(&map.read(cx).session.package)
            .map_or("", |m| m.kind.name());
        let all = work.all(Level::Object, &Default::default());
        let [low, high] = work.bounds(&work.vertices(&all)).unwrap_or_default();
        let count = |f: fn(&map_editor::zipper::model::Chunk) -> usize| -> usize {
            work.chunks.iter().map(f).sum()
        };
        let place = |p: [f32; 3]| p.map(number).join(", ");
        let lines = [
            format!("{kind}, in {}", model.archive),
            format!(
                "{} vertices, {} triangles, {} batches",
                count(|c| c.positions.len()),
                count(|c| c.triangles.len()),
                work.chunks.len()
            ),
            format!("From {} to {}", place(low), place(high)),
        ];
        let mut out = vec![page::section_title(model.name.clone()).into_any_element()];
        out.extend(lines.map(|l| page::muted(l).into_any_element()));
        out.push(buttons([
            self.button(
                "Fit Its Box",
                icons::SCREEN_NORMAL,
                "The box the game hides it by, after its shape changed",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| v.edit(json!({ "op": "fitBounds" }), cx));
                },
            ),
            self.button(
                "Remove Drawing",
                icons::TRASH,
                "Takes the selected drawings out of the model for good",
                cx,
                |this, _, cx| {
                    this.with_view(cx, |v, cx| {
                        let own = v.batches();
                        let mut names: Vec<String> = v
                            .work
                            .iter()
                            .flat_map(|w| &w.chunks)
                            .filter(|c| own.contains(&c.offset))
                            .map(|c| c.visual.clone())
                            .collect();
                        names.dedup();
                        if names.is_empty() {
                            return notifications::info(cx, "Select a drawing first.");
                        }
                        v.edit(json!({ "op": "hideVisual", "visuals": names }), cx);
                    });
                },
            ),
        ]));

        out.extend(self.parts_panel(map, view, window, cx));

        let mut add = section("Add a shape").child(page::muted(
            "It is drawn with the selection's texture, as part of the same drawing.",
        ));
        add = add
            .child(self.form("Size", |f| &mut f.size, [0.01, 1000.], window, cx))
            .child(self.form("Keep part", |f| &mut f.simplify, [0.05, 1.], window, cx))
            .child(self.form("Repeat every", |f| &mut f.tile, [0., 1000.], window, cx));
        let weak = cx.entity().downgrade();
        let replace = self.forms.replace;
        add = add.child(tick(
            "model-replace",
            "In place of what the drawing has",
            replace,
            move |on, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.forms.replace = on;
                    cx.notify();
                });
            },
        ));
        add = add.child(buttons([
            self.button(
                "Plane",
                icons::ADD,
                "A square on the floor",
                cx,
                |this, _, cx| {
                    let shape = json!({ "kind": "plane", "size": this.forms.size });
                    this.add_mesh(json!({ "primitive": shape }), cx);
                },
            ),
            self.button(
                "Cube",
                icons::ADD,
                "A box with sharp edges",
                cx,
                |this, _, cx| {
                    let shape = json!({ "kind": "cube", "size": this.forms.size });
                    this.add_mesh(json!({ "primitive": shape }), cx);
                },
            ),
            self.button(
                "Rounded Box",
                icons::ADD,
                "A box with soft edges",
                cx,
                |this, _, cx| {
                    let half = this.forms.size / 2.;
                    let shape = json!({
                        "kind": "box", "min": [-half, 0., -half], "max": [half, half * 2., half],
                        "radius": half / 5., "uvRect": [0., 0., 1., 1.],
                    });
                    this.add_mesh(json!({ "shapes": [shape] }), cx);
                },
            ),
            self.button(
                "OBJ…",
                icons::FILE,
                "A mesh of yours",
                cx,
                |this, window, cx| {
                    this.with_file(
                        "Add an OBJ",
                        &obj_types(),
                        window,
                        cx,
                        |this, path, _, cx| {
                            this.add_mesh(json!({ "objPath": path }), cx);
                        },
                    );
                },
            ),
        ]));
        out.push(add.into_any_element());

        let levels = self.forms.levels;
        let weak = cx.entity().downgrade();
        let mut round = section("Rounding an OBJ").child(page::muted(
            "The menu's Round an OBJ… softens a file of yours into a new one, as this says.",
        ));
        round = round.child(
            clickable("model-round".into(), false)
                .child(format!(
                    "Triangles become {}: click for {}",
                    if levels == 1 { 4 } else { 16 },
                    if levels == 1 { 16 } else { 4 },
                ))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.forms.levels = 3 - levels;
                        cx.notify();
                    });
                }),
        );
        round = round.child(self.form("Roundness", |f| &mut f.round, [0., 1.], window, cx));
        out.push(round.into_any_element());
        out
    }

    fn add_mesh(&mut self, mut op: Value, cx: &mut Context<Self>) {
        let Some(texture) = self.shown_texture(cx) else {
            return notifications::info(cx, "Pick a texture for it in the list first.");
        };
        op["op"] = "addMesh".into();
        op["texture"] = texture.into();
        op["replace"] = self.forms.replace.into();
        if self.forms.simplify < 1. {
            op["simplify"] = self.forms.simplify.into();
        }
        if self.forms.tile > 0. {
            op["uvTile"] = self.forms.tile.into();
        }
        self.with_view(cx, |v, cx| v.add_mesh(op, cx));
    }
}
