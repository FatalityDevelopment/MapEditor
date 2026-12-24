//! The panels on the right of a playing character: its bones, the clip and what the game does with it, what it wears,
//! its weapon with the scripts of what a shot starts, and the edits made.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use map_editor::{matrix::position_of, stage::Worn, zipper::motion};
use serde_json::json;

use super::{
    anim_page::{AnimPage, Beside, what_it_does},
    anim_view::AnimView,
    fields::{choice, labeled, number, panel, row, section, tabs, tick, tip},
    fx,
    side::{clickable, history},
};
use crate::{
    base::icons::{self, icon},
    workbench::page,
};

/// A turn as angles about X, then Y, then Z, in degrees, as `motion::worn` takes them.
fn angles(q: [f32; 4]) -> [f32; 3] {
    let m = motion::matrix([0.; 3], q);
    let y = (-m[2]).clamp(-1., 1.).asin();
    let (x, z) = if y.cos().abs() > 1e-4 {
        (m[6].atan2(m[10]), m[1].atan2(m[0]))
    } else {
        ((-m[9]).atan2(m[5]), 0.)
    };
    [x, y, z].map(|v| (v.to_degrees() * 100.).round() / 100.)
}

fn line(text: impl Into<SharedString>) -> AnyElement {
    page::muted(text).text_size(px(12.)).into_any_element()
}

impl AnimPage {
    pub fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view) = self.open.clone()?;
        self.fields.begin();
        let weak = cx.entity().downgrade();
        let all = [
            (Beside::Clip, "Clip"),
            (Beside::Bones, "Bones"),
            (Beside::Worn, "Worn"),
            (Beside::Weapon, "Weapon"),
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
            Beside::Clip => self.clip_panel(&view, window, cx),
            Beside::Bones => self.bones_panel(&view, window, cx),
            Beside::Worn => self.worn_panel(&view, window, cx),
            Beside::Weapon => self.weapon_panel(&view, window, cx),
        };
        Some(panel("anim-side", tabs, body).into_any_element())
    }

    // ── The clip ─────────────────────────────────────────────────────────────

    fn clip_panel(
        &mut self,
        view: &Entity<AnimView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let Some(c) = &v.playing else {
            return vec![line(
                "Choose a clip from the list. A second click plays it.",
            )];
        };
        let (name, own) = (c.name.clone(), c.own);
        let (seconds, frames) = (c.clip.seconds, c.clip.intervals);
        let about = format!(
            "{} bones, {:.1} frames a second, {}",
            c.clip.tracks.len(),
            c.clip.rate(),
            if own {
                "in the package"
            } else {
                "shared by all maps"
            },
        );
        let cues = c.cues.clone();
        let shared = v.tables.as_ref().map(|t| &t.shared.motions);
        let row_of = shared.and_then(|m| m.iter().find(|m| m.name.eq_ignore_ascii_case(&name)));
        let plays = row_of.map(|m| {
            let values = m.values.iter().map(|(k, v)| format!("{k} {}", number(*v)));
            m.flags.iter().cloned().chain(values).collect::<Vec<_>>()
        });
        let mut out = vec![section(name.clone()).into_any_element(), line(about)];
        if own {
            for (label, key, value) in [
                ("Seconds", "duration", seconds),
                ("Frames", "frames", frames as f32),
            ] {
                let (view, clip) = (view.clone(), name.clone());
                let id = format!("clip/{name}/{key}");
                let f = self.fields.number(id, value, window, cx, move |v, _, cx| {
                    let to = match key {
                        "frames" => json!(v.round().max(1.) as u64),
                        _ => json!(v),
                    };
                    let mut op = json!({ "op": "setAnimation", "name": clip });
                    op[key] = to;
                    view.update(cx, |w, cx| w.do_edit(&op, cx));
                });
                out.push(labeled(label, f).into_any_element());
            }
        }
        type Do = fn(&mut AnimPage, &mut Window, &mut Context<AnimPage>);
        let mut buttons: Vec<(&str, _, Do)> = vec![(
            if own {
                "Duplicate…"
            } else {
                "Copy into the Package…"
            },
            icons::COPY,
            |this, window, cx| this.copy_clip(window, cx),
        )];
        if own {
            buttons.push(("Rename…", icons::EDIT, |this, window, cx| {
                this.rename_clip(window, cx)
            }));
            buttons.push(("Delete", icons::TRASH, |this, _, cx| this.delete_clip(cx)));
        }
        let buttons = buttons.into_iter().map(|(name, glyph, f)| {
            page::tool(
                format!("clip-{name}"),
                glyph,
                Some(name.into()),
                true,
                false,
            )
            .on_click(cx.listener(move |this, _, window, cx| f(this, window, cx)))
        });
        let row = div().flex().flex_wrap().gap(px(4.)).children(buttons);
        out.push(row.into_any_element());
        if let Some(plays) = plays {
            let mut s = section("In the Game");
            if !plays.is_empty() {
                s = s.child(line(plays.join(" · ")));
            }
            if cues.is_empty() {
                s = s.child(line("It starts no effects."));
            }
            for (i, c) in cues.into_iter().enumerate() {
                let view = view.clone();
                let text = format!("{:.2} s  {}", c.time, c.effect);
                s = s.child(
                    clickable(format!("clip-cue-{i}").into(), false)
                        .flex_wrap()
                        .child(div().child(text))
                        .child(line(what_it_does(&c)))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |v, cx| {
                                v.runs = false;
                                v.set_time(c.time, cx)
                            })
                        }),
                );
            }
            out.push(s.into_any_element());
        }
        out
    }

    // ── The bones ────────────────────────────────────────────────────────────

    fn bones_panel(
        &mut self,
        view: &Entity<AnimView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let own = v.body.as_ref().map_or(0, |b| b.skeleton.bones.len());
        let picked = v.picked();
        let clip = v.playing.as_ref();
        let mut out = Vec::new();
        if let Some(b) = picked.map(|i| &v.bones()[i]) {
            // While it plays the numbers would change under what is typed.
            let changes = clip.is_some_and(|c| c.own) && b.track.is_some() && !v.runs;
            let (bone, frame) = (b.name.clone(), v.frame());
            let title = format!("{} at frame {}", b.name, v.frame());
            let place = position_of(&b.local);
            let turn = angles(motion::turn_of(&b.local));
            // A field is of its frame: it is left only after another one is shown.
            let id = format!("bone/{}/{}", b.name, v.frame());
            let mut s = section(title);
            if changes {
                for (label, values, turns) in [("Position", place, false), ("Rotation", turn, true)]
                {
                    let each = (0..3).map(|k| {
                        let view = view.clone();
                        let id = format!("{id}/{label}/{k}");
                        let bone = bone.clone();
                        self.fields
                            .number(id, values[k], window, cx, move |to, _, cx| {
                                let mut values = values;
                                values[k] = to;
                                view.update(cx, |v, cx| {
                                    v.runs = false;
                                    if turns {
                                        let m = motion::worn([0.; 3], values);
                                        let turn = Some(motion::turn_of(&m));
                                        v.set_key_at(&bone, frame, None, turn, cx);
                                    } else {
                                        v.set_key_at(&bone, frame, Some(values), None, cx);
                                    }
                                });
                            })
                    });
                    let each: Vec<_> = each.collect();
                    s = s.child(labeled(label, row(each)));
                }
            } else {
                let text = |v: [f32; 3]| v.map(number).join(", ");
                s = s
                    .child(labeled("Position", text(place)))
                    .child(labeled("Rotation", text(turn)));
            }
            out.push(s.into_any_element());
        }
        let v = view.read(cx);
        let mut list = section("Bones");
        for (i, b) in v.bones().iter().enumerate() {
            let moves = b.track.zip(v.playing.as_ref());
            let kind = match moves {
                _ if i >= own => "in the clip only",
                Some((t, c)) if c.clip.tracks[t].moves() => "moves",
                Some(_) => "still",
                None => "at rest",
            };
            let mut deep = 0;
            let mut at = b.parent;
            while let Some(p) = at {
                deep += 1;
                at = v.bones()[p].parent.filter(|q| *q < p);
            }
            let (view, name) = (view.clone(), b.name.clone());
            list = list.child(
                clickable(format!("bone-{i}").into(), picked == Some(i))
                    .py(px(1.))
                    .pl(px(6. + 8. * deep.min(12) as f32))
                    .child(div().flex_1().min_w_0().truncate().child(b.name.clone()))
                    .child(line(kind))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.pick(Some(name.clone()), cx))
                    }),
            );
        }
        out.push(list.into_any_element());
        out
    }

    // ── What it wears ────────────────────────────────────────────────────────

    fn worn_panel(
        &mut self,
        view: &Entity<AnimView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let mut out = Vec::new();
        if v.outfits.is_empty() {
            let text = match v
                .tables
                .as_ref()
                .is_some_and(|t| t.shared.characters.is_some())
            {
                true => "The game has no kind of character that is drawn with this model.",
                false => {
                    "There is no READERC.ZAR in the map's folder or the two above it, which says who wears what."
                }
            };
            out.push(line(text));
        } else {
            let names = v.outfits.iter().map(|o| o.kind.clone().into()).collect();
            let to = view.clone();
            let pick = choice("anim-outfit", names, Some(v.outfit), move |i, _, cx| {
                to.update(cx, |v, cx| v.show_outfit(i, cx))
            });
            out.push(labeled("Kind", pick).into_any_element());
        }
        let mut list = section("On Its Bones");
        for (i, m) in v.mounts.iter().enumerate() {
            let shown = v.is_shown(m);
            let (tick_to, off) = (view.clone(), view.clone());
            let on = self.mount == Some(i);
            let about = match shown {
                true => m.worn.bone.clone(),
                false => format!("{}, hidden by the game", m.worn.bone),
            };
            list = list.child(
                clickable(format!("worn-{i}").into(), on)
                    .child(tick(("worn-on", i), "", m.worn.on, move |on, _, cx| {
                        cx.stop_propagation();
                        tick_to.update(cx, |v, cx| v.change_mount(i, |w| w.on = on, cx))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(m.worn.name.clone()),
                    )
                    .child(line(about))
                    .when(m.attached, |d| {
                        d.child(
                            tip(div().id(("worn-off", i)), "Take it off")
                                .child(icon(icons::CLOSE, px(14.)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    off.update(cx, |v, cx| v.detach(i, cx))
                                }),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mount = if on { None } else { Some(i) };
                        cx.notify();
                    })),
            );
        }
        if v.mounts.is_empty() {
            list = list.child(line("Nothing."));
        }
        out.push(list.into_any_element());
        let chosen = self.mount.and_then(|i| Some((i, v.mounts.get(i)?)));
        if let Some((i, m)) = chosen {
            let (w, attached) = (m.worn.clone(), m.attached);
            out.push(self.place_of(i, &w, attached, view, window, cx));
        }
        let v = view.read(cx);
        if let Some(c) = &v.playing {
            let text = format!("Attach to {}…", c.name);
            let b = page::tool("anim-attach", icons::ADD, Some(text), true, false);
            let b = b.on_click(cx.listener(|this, _, window, cx| this.attach(window, cx)));
            out.push(div().flex().child(b).into_any_element());
            out.push(line(
                "What a character wears is in the game's tables, so changes to it here are only tried out. What is \
                 attached is kept for this clip on this computer.",
            ));
        }
        out
    }

    fn place_of(
        &mut self,
        i: usize,
        w: &Worn,
        attached: bool,
        view: &Entity<AnimView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bones: Vec<String> = view
            .read(cx)
            .bones()
            .iter()
            .map(|b| b.name.clone())
            .collect();
        if !bones.iter().any(|b| b.eq_ignore_ascii_case(&w.bone)) {
            bones.insert(0, w.bone.clone());
        }
        let on = bones.iter().position(|b| b.eq_ignore_ascii_case(&w.bone));
        let to = view.clone();
        let names = bones.iter().map(|b| b.clone().into()).collect();
        let bone = choice("worn-bone", names, on, move |b, _, cx| {
            let bone = bones[b].clone();
            to.update(cx, |v, cx| v.change_mount(i, |w| w.bone = bone, cx))
        });
        let mut s = section(w.name.clone()).child(labeled("Bone", bone));
        type Of = fn(&mut Worn) -> &mut [f32; 3];
        let parts: [(&str, [f32; 3], Of); 2] = [
            ("Position", w.place, |w| &mut w.place),
            ("Rotation", w.turn, |w| &mut w.turn),
        ];
        for (label, values, of) in parts {
            let each = (0..3).map(|k| {
                let view = view.clone();
                let id = format!("worn/{attached}/{}/{label}/{k}", w.name);
                self.fields
                    .number(id, values[k], window, cx, move |to, _, cx| {
                        view.update(cx, |v, cx| v.change_mount(i, |w| of(w)[k] = to, cx))
                    })
            });
            let each: Vec<_> = each.collect();
            s = s.child(labeled(label, row(each)));
        }
        s.into_any_element()
    }

    // ── The weapon ───────────────────────────────────────────────────────────

    fn weapon_panel(
        &mut self,
        view: &Entity<AnimView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let Some(g) = &v.gun else {
            let text = match v
                .tables
                .as_ref()
                .is_some_and(|t| t.shared.weapons.is_empty())
            {
                true => {
                    "There is no ZWEAPON.ZAR in the map's folder or the two above it, which has the weapons."
                }
                false => "Choose a weapon above.",
            };
            return vec![line(text)];
        };
        let list = g.effects(&v.effects);
        let mut out = vec![
            section(g.name.clone())
                .child(labeled("Model", g.model[1].clone()))
                .child(labeled("Shots", format!("{} s apart", number(g.wait))))
                .into_any_element(),
        ];
        if list.is_empty() {
            out.push(line("The package does not have the effect of its shots."));
        } else if g.mark("firepoint").is_none() {
            out.push(line(
                "Its model does not say where shots leave it, so none is shown.",
            ));
        }
        if !v.shots.skipped.is_empty() {
            let all: Vec<_> = v.shots.skipped.iter().cloned().collect();
            out.push(line(format!("Not shown here: {}.", all.join(", "))));
        }
        let effects: Vec<_> = list.into_iter().map(|e| v.effects[e].clone()).collect();
        // A change is fired at once, to be seen.
        let view = view.clone();
        let edit: fx::Edit = Rc::new(move |op, cx| {
            view.update(cx, |v, cx| {
                if v.do_edit(&op, cx).is_some() {
                    v.fire(cx);
                }
            })
        });
        for e in effects {
            let mut s = section(e.name.clone());
            for t in &e.tracks {
                s = s.child(line(format!("On {}", t.target)));
                for i in &t.instructions {
                    let fields = &mut self.fields;
                    s = s.child(fx::instruction(fields, &e.name, i, &edit, window, cx));
                }
            }
            out.push(s.into_any_element());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_are_those_a_turn_was_made_of() {
        for v in [
            [0., 0., 0.],
            [30., -45., 120.],
            [-170., 10., 5.],
            [20., 90., 0.],
        ] {
            let q = motion::turn_of(&motion::worn([0.; 3], v));
            let m = motion::worn([0.; 3], angles(q));
            let n = motion::worn([0.; 3], v);
            assert!(m.iter().zip(n).all(|(a, b)| (a - b).abs() < 1e-3), "{v:?}");
        }
    }
}
