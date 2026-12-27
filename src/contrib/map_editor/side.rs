//! The panels on the right of the map: what is selected, what is about to be placed, the map's actions, its mission
//! and the edits made.

use std::{path::Path, rc::Rc};

use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, rgb,
};
use map_editor::{
    actions::{self, Fields as Row, Kind},
    arrange::{Align, COPIES, Repeat},
    prefabs,
    scene::{Scene, Target},
    zipper::{
        geo::At,
        package::{Model, ModelKind},
        points,
    },
};
use serde_json::{Value, json};

use super::{
    fields::{choice, labeled, number, panel, row, section, tabs, tick, tip},
    maps::{self, Map, Notes},
    page::{Beside, MapPage},
    screen::Viewed,
    things::{Options, Pick, Placing, Varies},
    viewport::{CHANNEL, Mode, Viewport},
};
use crate::{
    base::icons::{self, icon},
    platform::notifications,
    theme,
    workbench::{page, quick_input},
};

const WARNING: u32 = 0xcca700;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// A value as a panel shows it.
fn shown(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => number(n.as_f64().unwrap_or(0.) as f32),
        Value::Array(a) => a.iter().map(shown).collect::<Vec<_>>().join(", "),
        v => v.to_string(),
    }
}

/// What was typed for a value, of the type it had.
fn typed(text: &str, was: &Value) -> Value {
    match was {
        Value::Number(n) if n.is_i64() || n.is_u64() => {
            text.parse::<i64>().map_or(json!(text), |v| json!(v))
        }
        Value::Number(_) => text.parse::<f64>().map_or(json!(text), |v| json!(v)),
        _ => json!(text),
    }
}

/// A line of a panel that is a button.
pub fn clickable(id: SharedString, on: bool) -> gpui_kit::Stateful<gpui_kit::Div> {
    let d = div()
        .id(gpui_kit::ElementId::Name(id))
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .py(px(3.))
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::list_hover()));
    if on {
        d.bg(theme::list_active_selection())
    } else {
        d
    }
}

impl MapPage {
    pub fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (map, view) = self.open.clone()?;
        self.fields.begin();
        let weak = cx.entity().downgrade();
        let all = [
            (Beside::Item, "Item"),
            (Beside::Place, "Place"),
            (Beside::Actions, "Actions"),
            (Beside::Mission, "Mission"),
            (Beside::History, "History"),
        ];
        let tabs = tabs(&all, self.beside, move |to, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.beside = to;
                cx.notify();
            });
        });
        let body = match self.beside {
            Beside::Item => self.item_panel(&map, &view, window, cx),
            Beside::Place => self.place_panel(&map, &view, window, cx),
            Beside::Actions => self.actions_panel(&map, &view, window, cx),
            Beside::Mission => self.mission_panel(&map, &view, window, cx),
            Beside::History => history(&map, cx),
        };
        Some(panel("map-side", tabs, body).into_any_element())
    }

    // ── What is selected ─────────────────────────────────────────────────────

    fn item_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let v = view.read(cx);
        let Some(scene) = map.read(cx).scene.clone() else {
            return Vec::new();
        };
        let things = v.chosen(&scene);
        let mut out = match &things[..] {
            [] => {
                let text = "Select something: click it, or hold Shift and drag round several.";
                return vec![page::muted(text).into_any_element()];
            }
            [(pick, item, m)] => {
                let (pick, m) = (pick.clone(), *m);
                let target = scene.items[*item].target;
                self.one(&pick, target, m, &scene, view, window, cx)
            }
            many => {
                let of = many.iter().map(|t| t.0.clone()).collect();
                self.several(of, view, window, cx)
            }
        };
        if things.iter().any(|t| matches!(t.0, Pick::Placed { .. })) {
            let button = |id: &'static str, glyph, label: &str| {
                page::tool(id, glyph, Some(label.into()), true, false)
            };
            let on = |f: fn(&mut Viewport, &mut Context<Viewport>)| {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                    view.update(cx, f);
                }
            };
            let tools = div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .pt(px(6.))
                .child(
                    tip(
                        button("map-drop", icons::DEBUG_STEP_INTO, "Drop"),
                        "Stand it on the ground (End)",
                    )
                    .on_click(on(Viewport::drop_down)),
                )
                .child(
                    tip(
                        button("map-same", icons::CHECK_ALL, "Same"),
                        "Select all of the same model (Ctrl+Shift+A)",
                    )
                    .on_click(on(Viewport::select_same)),
                )
                .child(
                    tip(
                        button("map-hide", icons::EYE_CLOSED, "Hide"),
                        "Do not draw it (H)",
                    )
                    .on_click(on(Viewport::hide)),
                )
                .child(
                    tip(
                        button("map-isolate", icons::EYE, "Isolate"),
                        "Draw nothing else that is placed (Shift+H)",
                    )
                    .on_click(on(Viewport::isolate)),
                )
                .child(
                    tip(
                        button("map-prefab", icons::SAVE, "Prefab…"),
                        "Keep it as a prefab, to place again here or in another map",
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.save_prefab(window, cx))),
                );
            // Those of other games take fewer edits.
            let tools = match map.read(cx).session.package.guest {
                Some(_) => tools,
                None => tools.child(
                    tip(
                        button("map-replace", icons::ARROW_SWAP, "Replace…"),
                        "Put another model where it is, with the same place, turn, size and name",
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.replace_model(window, cx))),
                ),
            };
            out.push(tools.into_any_element());
        }
        out.push(self.copies(view, window, cx));
        if things.iter().any(|t| matches!(t.0, Pick::Placed { .. })) {
            out.push(self.varies(view, window, cx));
        }
        out
    }

    /// Copies of what is selected in a row, or round.
    fn copies(
        &mut self,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let by = view.read(cx).copies;
        let set = |f: fn(&mut Repeat, f32)| {
            let view = view.clone();
            move |v: f32, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    f(&mut w.copies, v);
                    cx.notify();
                })
            }
        };
        let f = &mut self.fields;
        let count = f.number(
            "copies/count",
            by.count as f32,
            window,
            cx,
            set(|r, v| r.count = v.round().clamp(1., COPIES as f32) as usize),
        );
        let step = [
            f.number(
                "copies/x",
                by.step[0],
                window,
                cx,
                set(|r, v| r.step[0] = v),
            ),
            f.number(
                "copies/y",
                by.step[1],
                window,
                cx,
                set(|r, v| r.step[1] = v),
            ),
            f.number(
                "copies/z",
                by.step[2],
                window,
                cx,
                set(|r, v| r.step[2] = v),
            ),
        ];
        let turn = f.number("copies/turn", by.turn, window, cx, set(|r, v| r.turn = v));
        let ground = {
            let view = view.clone();
            move |on: bool, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    w.copies.ground = on;
                    cx.notify();
                })
            }
        };
        let make = page::tool(
            "map-copies",
            icons::COPY,
            Some("Make Copies".into()),
            true,
            false,
        );
        let view = view.clone();
        section("Copies")
            .child(labeled("Count", count))
            .child(labeled("Step", row(step)))
            .child(labeled("Turn each", turn))
            .child(tick("map-copies-ground", "Follow the ground", by.ground, ground))
            .child(
                div().flex().child(
                    tip(
                        make,
                        "Each a step on from the one before. With a turn they go round: 7 with 45 degrees close a ring.",
                    )
                    .debug_selector(|| "map-copies".into())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.fields.settle("copies/", window, cx);
                        view.update(cx, |v, cx| v.repeat(cx));
                    })),
                ),
            )
            .into_any_element()
    }

    /// Turns and sizes by chance.
    fn varies(
        &mut self,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let by = view.read(cx).varies;
        let set = |f: fn(&mut Varies, f32)| {
            let view = view.clone();
            move |v: f32, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    f(&mut w.varies, v);
                    cx.notify();
                })
            }
        };
        let f = &mut self.fields;
        let turn = f.number(
            "vary/turn",
            by.turn,
            window,
            cx,
            set(|o, v| o.turn = v.abs().min(180.)),
        );
        let sizes = [
            f.number(
                "vary/low",
                by.scale[0],
                window,
                cx,
                set(|o, v| {
                    o.scale[0] = v.clamp(0.01, 100.);
                    o.scale[1] = o.scale[1].max(o.scale[0]);
                }),
            ),
            f.number(
                "vary/high",
                by.scale[1],
                window,
                cx,
                set(|o, v| {
                    o.scale[1] = v.clamp(0.01, 100.);
                    o.scale[0] = o.scale[0].min(o.scale[1]);
                }),
            ),
        ];
        let make = page::tool("map-vary", icons::REFRESH, Some("Vary".into()), true, false);
        let view = view.clone();
        section("Vary")
            .child(labeled("Turn, up to", turn))
            .child(labeled("Times size", row(sizes)))
            .child(
                div().flex().child(
                    tip(
                        make,
                        "Turns and sizes each by chance, so that they do not look alike",
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.fields.settle("vary/", window, cx);
                        view.update(cx, |v, cx| v.vary(cx));
                    })),
                ),
            )
            .into_any_element()
    }

    /// Asks for the model to put where what is selected is.
    fn replace_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((map, view)) = self.open.clone() else {
            return;
        };
        let of = |m: &Model| matches!(m.kind, ModelKind::Prop | ModelKind::Library);
        let all = map.read(cx).session.package.models();
        let mut names: Vec<String> = all
            .iter()
            .filter(|m| of(m))
            .map(|m| m.name.clone())
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        let picks: Rc<[Pick]> = view.read(cx).selected.clone().into();
        let lines = names.iter().map(|n| (n.clone(), String::new())).collect();
        super::choose(
            "Replace with which model?",
            lines,
            window,
            cx,
            move |i, _, cx| {
                let Some(model) = names.get(i) else { return };
                view.update(cx, |v, cx| {
                    v.with_picks(&picks, cx, |v, cx| v.replace_model(model, cx))
                });
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn one(
        &mut self,
        pick: &Pick,
        target: Target,
        m: map_editor::matrix::Matrix,
        scene: &Scene,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let key = |what: &str| format!("item/{pick:?}/{what}");
        let numbers = Viewport::numbers(&m);
        let edit = |f: fn(&mut Viewport, f32, [f32; 5], &mut Context<Viewport>)| {
            let (view, of) = (view.clone(), [pick.clone()]);
            move |v: f32, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    w.with_picks(&of, cx, |w, cx| f(w, v, numbers, cx))
                })
            }
        };
        match target {
            Target::Instance(i) => {
                let i = &scene.instances[i];
                let kind = match i.at {
                    At::Geo(n) => format!("Prop, record {n}"),
                    At::Clutter(n) => format!("Clutter {n}"),
                    At::Placed(_) if i.fixed => "Part of the map, which cannot be moved".into(),
                    At::Placed(n) => format!("Thing {n}"),
                };
                out.push(page::section_title(i.name.clone()).into_any_element());
                out.push(page::muted(kind).into_any_element());
                out.push(page::muted(format!("Model: {}", i.model)).into_any_element());
                if i.resolved {
                    let view = view.clone();
                    let button = page::tool(
                        "map-edit-model",
                        icons::LAYERS,
                        Some("Edit Its Model".into()),
                        true,
                        false,
                    );
                    let button = tip(button, "Opens it in the Model Editor (double-click it)");
                    out.push(
                        div()
                            .flex()
                            .child(button.on_click(move |_, window, cx| {
                                view.update(cx, |v, cx| v.open_model(window, cx));
                            }))
                            .into_any_element(),
                    );
                }
                if !i.resolved {
                    let text = "The package does not have this model.";
                    out.push(
                        div()
                            .text_color(rgb(WARNING))
                            .child(text)
                            .into_any_element(),
                    );
                }
                if !i.path.is_empty() {
                    out.push(page::muted(i.path.clone()).into_any_element());
                }
                let f = &mut self.fields;
                let place = [
                    f.number(
                        key("x"),
                        numbers[0],
                        window,
                        cx,
                        edit(|w, v, n, cx| w.move_by([v - n[0], 0., 0.], cx)),
                    ),
                    f.number(
                        key("y"),
                        numbers[1],
                        window,
                        cx,
                        edit(|w, v, n, cx| w.move_by([0., v - n[1], 0.], cx)),
                    ),
                    f.number(
                        key("z"),
                        numbers[2],
                        window,
                        cx,
                        edit(|w, v, n, cx| w.move_by([0., 0., v - n[2]], cx)),
                    ),
                ];
                out.push(labeled("X, Y, Z", row(place)).into_any_element());
                let yaw = f.number(
                    key("yaw"),
                    numbers[3],
                    window,
                    cx,
                    edit(|w, v, n, cx| w.turn_by(v - n[3], cx)),
                );
                out.push(labeled("Yaw", yaw).into_any_element());
                let size = edit(|w, v, _, cx| {
                    if v > 0. {
                        w.set_scale(v, cx);
                    }
                });
                let size = f.number(key("scale"), numbers[4], window, cx, size);
                out.push(labeled("Scale", size).into_any_element());
            }
            Target::Point(i) => {
                let p = &scene.points[i];
                out.push(page::section_title(p.name.clone()).into_any_element());
                let cell = format!("Cell {}, {}", p.cell[0], p.cell[1]);
                out.push(page::muted(cell).into_any_element());
                let set = |view: Entity<Viewport>, name: String, field: &'static str| {
                    move |v: Value, cx: &mut App| {
                        let mut op = json!({ "op": "setPoint", "name": name });
                        op[field] = v.clone();
                        view.update(cx, |w, cx| {
                            if w.edit(&op, cx).is_some() && field == "newName" {
                                let new = v.as_str().unwrap_or_default();
                                // Something else may be selected by now.
                                for p in &mut w.selected {
                                    if *p == Pick::Point(name.clone()) {
                                        *p = Pick::Point(new.to_owned());
                                    }
                                }
                            }
                        });
                    }
                };
                let rename = set(view.clone(), p.name.clone(), "newName");
                let name = self
                    .fields
                    .text(key("name"), &p.name, window, cx, move |t, _, cx| {
                        rename(json!(t), cx)
                    });
                out.push(labeled("Name", name).into_any_element());
                let kinds = [points::Kind::Start, points::Kind::Waypoint];
                let on = kinds.iter().position(|k| *k == p.kind);
                let retype = set(view.clone(), p.name.clone(), "kind");
                let pick = move |i: usize, _: &mut Window, cx: &mut App| {
                    retype(json!(kinds[i].name()), cx)
                };
                let names = kinds.iter().map(|k| k.name().into()).collect();
                out.push(
                    labeled("Kind", choice("map-point-kind", names, on, pick)).into_any_element(),
                );
                let team = set(view.clone(), p.name.clone(), "team");
                let team =
                    self.fields
                        .number(key("team"), p.team as f32, window, cx, move |v, _, cx| {
                            team(json!(v as u8), cx)
                        });
                out.push(labeled("Team", team).into_any_element());
                let (px_, pz) = (p.x, p.z);
                let place = [
                    self.fields.number(
                        key("x"),
                        px_,
                        window,
                        cx,
                        edit(|w, v, n, cx| w.move_by([v - n[0], 0., 0.], cx)),
                    ),
                    self.fields.number(
                        key("z"),
                        pz,
                        window,
                        cx,
                        edit(|w, v, n, cx| w.move_by([0., 0., v - n[2]], cx)),
                    ),
                ];
                out.push(labeled("X, Z", row(place)).into_any_element());
            }
            Target::Solid => {}
        }
        out
    }

    fn several(
        &mut self,
        of: Rc<[Pick]>,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        out.push(page::section_title(format!("{} things", of.len())).into_any_element());
        let edit = |f: fn(&mut Viewport, f32, &mut Context<Viewport>)| {
            let (view, of) = (view.clone(), of.clone());
            move |v: f32, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| w.with_picks(&of, cx, |w, cx| f(w, v, cx)))
            }
        };
        let f = &mut self.fields;
        // They show nothing of what is selected: what is typed is done once.
        let by = [
            f.number(
                "many/x",
                0.,
                window,
                cx,
                edit(|w, v, cx| w.move_by([v, 0., 0.], cx)),
            ),
            f.number(
                "many/y",
                0.,
                window,
                cx,
                edit(|w, v, cx| w.move_by([0., v, 0.], cx)),
            ),
            f.number(
                "many/z",
                0.,
                window,
                cx,
                edit(|w, v, cx| w.move_by([0., 0., v], cx)),
            ),
        ];
        out.push(labeled("Move by", row(by)).into_any_element());
        let turn = f.number(
            "many/turn",
            0.,
            window,
            cx,
            edit(|w, v, cx| w.turn_by(v, cx)),
        );
        out.push(labeled("Turn by", turn).into_any_element());
        let size = edit(|w, v, cx| {
            if v > 0. {
                w.set_scale(v, cx);
            }
        });
        let size = f.text("many/scale", "", window, cx, move |t, window, cx| {
            if let Ok(v) = t.parse::<f32>() {
                size(v, window, cx);
            }
        });
        out.push(labeled("All to scale", size).into_any_element());
        let ways = [
            (Align::Low, "Min"),
            (Align::Middle, "Middle"),
            (Align::High, "Max"),
            (Align::Spread, "Spread"),
        ];
        let mut lines = section("Line up");
        for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(page::muted(name).w(px(14.)));
            for (how, label) in ways {
                let view = view.clone();
                line = line.child(
                    clickable(format!("map-align-{name}-{label}").into(), false)
                        .border_1()
                        .border_color(theme::widget_border())
                        .child(label)
                        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.align(axis, how, cx))),
                );
            }
            lines = lines.child(line);
        }
        out.push(lines.into_any_element());
        out
    }

    fn save_prefab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((map, view)) = self.open.clone() else {
            return;
        };
        let picked: Vec<At> = view
            .read(cx)
            .selected
            .iter()
            .filter_map(|p| match p {
                Pick::Placed { at, .. } => Some(*at),
                Pick::Point(_) => None,
            })
            .collect();
        let weak = cx.entity().downgrade();
        let ask = move |name: String, _: &mut Window, cx: &mut App| {
            let saved = maps::prefab_folder()
                .ok_or_else(|| "There is no folder for prefabs.".to_owned())
                .and_then(|dir| {
                    let p = &map.read(cx).session.package;
                    prefabs::save(&dir, p, name.trim(), &picked, None, false)
                });
            match saved {
                Ok(_) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.prefabs = None;
                        this.beside = Beside::Place;
                        cx.notify();
                    });
                }
                Err(e) => notifications::error(cx, e, CHANNEL),
            }
        };
        quick_input::prompt("The prefab's name", ask, window, cx);
    }

    // ── What is about to be placed ───────────────────────────────────────────

    fn place_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let v = view.read(cx);
        let (o, mode) = (v.options, v.mode.clone());
        let model = match &mode {
            Mode::Place(Placing::Model(m)) | Mode::Brush(m) => Some(m.clone()),
            _ => None,
        };
        let set = |f: fn(&mut Options, f32)| {
            let view = view.clone();
            move |v: f32, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    f(&mut w.options, v);
                    w.redraw(cx);
                })
            }
        };
        let flag = |f: fn(&mut Options, bool)| {
            let view = view.clone();
            move |on: bool, _: &mut Window, cx: &mut App| {
                view.update(cx, |w, cx| {
                    f(&mut w.options, on);
                    w.redraw(cx);
                })
            }
        };
        match &model {
            Some(model) => {
                out.push(page::section_title(model.clone()).into_any_element());
                let modes = [
                    (
                        "Place",
                        Mode::Place(Placing::Model(model.clone())),
                        "One where you click (P)",
                    ),
                    (
                        "Paint",
                        Mode::Brush(model.clone()),
                        "Many as clutter, with a brush (B)",
                    ),
                ];
                let mut line = div().flex().gap(px(4.));
                for (name, to, about) in modes {
                    let (on, view) = (mode == to, view.clone());
                    let glyph = if name == "Place" {
                        icons::ADD
                    } else {
                        icons::EDIT
                    };
                    let button = page::tool(
                        format!("map-mode-{name}"),
                        glyph,
                        Some(name.into()),
                        true,
                        on,
                    );
                    line = line.child(tip(button, about).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.set_mode(to.clone(), cx));
                    }));
                }
                out.push(line.into_any_element());
            }
            None => {
                let text = "Pick a model in the list on the left, or a prefab here, then click on the map.";
                out.push(page::muted(text).into_any_element());
            }
        }
        let f = &mut self.fields;
        if matches!(mode, Mode::Brush(_)) {
            let b = o.brush;
            let mut s = section("Brush");
            for (name, value, change) in [
                (
                    "Radius",
                    b.radius,
                    (|o, v| o.brush.radius = v.clamp(1., 1000.)) as fn(&mut Options, f32),
                ),
                ("Spacing", b.spacing, |o, v| {
                    o.brush.spacing = v.clamp(0.5, 1000.)
                }),
                ("Density", b.density, |o, v| {
                    o.brush.density = v.clamp(0.01, 1.)
                }),
                ("Steepest", b.slope, |o, v| o.brush.slope = v.clamp(0., 90.)),
            ] {
                s = s.child(labeled(
                    name,
                    f.number(format!("brush/{name}"), value, window, cx, set(change)),
                ));
            }
            s = s.child(tick(
                "map-erase",
                "Take away instead",
                o.erase,
                flag(|o, on| o.erase = on),
            ));
            out.push(s.into_any_element());
        } else {
            let kinds = vec![
                "As the map has it".into(),
                "As clutter".into(),
                "As a prop".into(),
            ];
            let on = match o.clutter {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            };
            let to = view.clone();
            let pick = move |i: usize, _: &mut Window, cx: &mut App| {
                to.update(cx, |v, cx| {
                    v.options.clutter = [None, Some(true), Some(false)][i];
                    cx.notify();
                })
            };
            out.push(choice("map-place-kind", kinds, Some(on), pick));
        }
        let mut s = section("New ones");
        s = s.child(labeled(
            "Yaw",
            f.number("place/yaw", o.yaw, window, cx, set(|o, v| o.yaw = v)),
        ));
        s = s.child(tick(
            "map-random-yaw",
            "Any yaw",
            o.random_yaw,
            flag(|o, on| o.random_yaw = on),
        ));
        let sizes = [
            f.number(
                "place/low",
                o.scale[0],
                window,
                cx,
                set(|o, v| {
                    o.scale[0] = v.clamp(0.01, 100.);
                    o.scale[1] = o.scale[1].max(o.scale[0]);
                }),
            ),
            f.number(
                "place/high",
                o.scale[1],
                window,
                cx,
                set(|o, v| {
                    o.scale[1] = v.clamp(0.01, 100.);
                    o.scale[0] = o.scale[0].min(o.scale[1]);
                }),
            ),
        ];
        s = s.child(labeled("Scale, to", row(sizes)));
        s = s.child(tick(
            "map-lean",
            "Along the slope",
            o.lean,
            flag(|o, on| o.lean = on),
        ));
        out.push(s.into_any_element());

        let list = self.prefabs.get_or_insert_with(|| {
            let dir = maps::prefab_folder();
            dir.map(|d| prefabs::list(&d)).unwrap_or(Value::Null)
        });
        let mut s = section("Prefabs");
        let all = list.as_array().cloned().unwrap_or_default();
        if all.is_empty() {
            let text = "Select props and clutter, then Prefab… in the Item panel keeps them to be placed again.";
            s = s.child(page::muted(text));
        }
        let package = map.read(cx).session.package.clone();
        for p in all {
            let name = text(&p["name"]).to_owned();
            let models = p["models"].as_array().cloned().unwrap_or_default();
            let lacks: Vec<_> = models
                .iter()
                .map(text)
                .filter(|m| package.resolve(m).is_none())
                .collect();
            let about = match (&p["problem"], lacks.first()) {
                (Value::String(e), _) => e.clone(),
                (_, Some(m)) => format!("This map does not have its model {m}."),
                _ => models.iter().map(text).collect::<Vec<_>>().join(", "),
            };
            let on = mode == Mode::Place(Placing::Prefab(name.clone()));
            let (view, gone) = (view.clone(), name.clone());
            let line = clickable(format!("map-prefab-{name}").into(), on)
                .child(icon(icons::LAYERS, px(14.)))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .child(page::muted(shown(&p["items"])))
                .child(
                    div()
                        .id(gpui_kit::ElementId::Name(
                            format!("map-prefab-gone-{name}").into(),
                        ))
                        .child(icon(icons::TRASH, px(13.)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(dir) = maps::prefab_folder()
                                && let Err(e) = prefabs::delete(&dir, &gone)
                            {
                                notifications::error(cx, e, CHANNEL);
                            }
                            this.prefabs = None;
                            cx.notify();
                        })),
                )
                .on_click(move |_, _, cx| {
                    let to = Mode::Place(Placing::Prefab(name.clone()));
                    view.update(cx, |v, cx| v.set_mode(to, cx));
                });
            s = s.child(tip(line, about));
        }
        out.push(s.into_any_element());
        out
    }

    // ── Actions ──────────────────────────────────────────────────────────────

    /// The name an action on what is selected would have for its node, with the prop to give it to when others have
    /// the same.
    fn node_of(scene: &Scene, pick: &Pick) -> Option<(String, Option<usize>)> {
        let Pick::Placed { at: At::Geo(n), .. } = pick else {
            return None;
        };
        let i = scene.instances.iter().find(|i| i.at == At::Geo(*n))?;
        let same = scene
            .instances
            .iter()
            .filter(|o| o.name.eq_ignore_ascii_case(&i.name));
        if same.count() < 2 {
            return Some((i.name.clone(), None));
        }
        let name = (1..10_000)
            .map(|k| format!("{}_act{k}", i.name))
            .find(|n| {
                !scene
                    .instances
                    .iter()
                    .any(|o| o.name.eq_ignore_ascii_case(n))
            })?;
        Some((name, Some(*n)))
    }

    fn actions_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let (Some(notes), Some(scene)) = (map.read(cx).notes.clone(), map.read(cx).scene.clone())
        else {
            return out;
        };
        let data = &notes.actions;
        if data["hasReader"] != true {
            let text = "The package has no READERM.ZAR, where a map's actions are.";
            return vec![page::muted(text).into_any_element()];
        }
        let rows: Vec<Row> = data["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r.as_object().cloned())
            .collect();
        let picked = view.read(cx).selected.last().cloned();
        let node = picked.as_ref().and_then(|p| Self::node_of(&scene, p));
        let name = picked.as_ref().and_then(|p| match p {
            Pick::Placed { at, .. } => scene
                .instances
                .iter()
                .find(|i| i.at == *at)
                .map(|i| i.name.clone()),
            Pick::Point(_) => None,
        });
        // The selected prop's action, unless another is open.
        let own = |r: &Row| {
            name.as_ref()
                .is_some_and(|n| actions::first(r, "node").eq_ignore_ascii_case(n))
        };
        if self.acted != picked {
            self.acted = picked.clone();
            if let Some(i) = rows.iter().position(own) {
                self.action = Some(i);
            } else if picked.is_some() {
                self.action = None;
            }
        }
        if let Some((node, rename)) = node {
            let (view, data) = (view.clone(), data.clone());
            let kinds: Vec<Kind> = Kind::ALL
                .into_iter()
                .filter(|k| *k != Kind::Other)
                .collect();
            let names = kinds.iter().map(|k| k.label().into()).collect();
            let weak = cx.entity().downgrade();
            let (count, on) = (rows.len(), node.clone());
            let add = move |i: usize, _: &mut Window, cx: &mut App| {
                let mut op = json!({ "op": "mapAction", "row": -1, "fields": actions::new(kinds[i], &data, &on) });
                if let Some(n) = rename {
                    op["renamePlacement"] = json!(n);
                }
                if view.update(cx, |v, cx| v.edit(&op, cx)).is_some() {
                    let _ = weak.update(cx, |this, _| this.action = Some(count));
                }
            };
            let add = choice("map-new-action", names, None, add);
            out.push(page::muted(format!("New action on {node}")).into_any_element());
            out.push(add);
        } else {
            let text = "What the player can do on the map. Select a prop to give it an action.";
            out.push(page::muted(text).into_any_element());
        }
        if let Some((i, fields)) = self.action.and_then(|i| Some((i, rows.get(i)?.clone()))) {
            out.extend(self.action_form(i, &fields, data, view, window, cx));
        }
        for kind in Kind::ALL {
            let of: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| Kind::of(r) == kind)
                .collect();
            if of.is_empty() {
                continue;
            }
            let mut s = section(format!("{} ({})", kind.label(), of.len()));
            for (i, r) in of {
                let node = actions::first(r, "node");
                let there = notes.action_marks.iter().any(|m| m.3 == i);
                let to = scene
                    .instances
                    .iter()
                    .position(|o| o.name.eq_ignore_ascii_case(&node));
                let to = to.and_then(|i| Pick::of(&scene, Target::Instance(i)));
                let view = view.clone();
                let line = clickable(format!("map-action-{i}").into(), self.action == Some(i))
                    .child(
                        div()
                            .size(px(9.))
                            .flex_none()
                            .rounded_full()
                            .bg(rgb(kind.color())),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(node))
                    .children(
                        (!there).then(|| div().text_color(rgb(WARNING)).child("not on the map")),
                    )
                    .on_click(cx.listener(move |this, e: &gpui_kit::ClickEvent, _, cx| {
                        this.action = Some(i);
                        this.acted = to.clone();
                        let twice = e.click_count() == 2;
                        view.update(cx, |v, cx| {
                            v.select(to.clone().into_iter().collect(), cx);
                            if twice && !v.selected.is_empty() {
                                v.frame_selected(cx);
                            }
                        });
                        cx.notify();
                    }));
                s = s.child(line);
            }
            out.push(s.into_any_element());
        }
        out
    }

    fn action_form(
        &mut self,
        at: usize,
        fields: &Row,
        data: &Value,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let kind = Kind::of(fields);
        let put = {
            let view = view.clone();
            move |fields: Row, cx: &mut App| {
                let op = json!({ "op": "mapAction", "row": at, "fields": fields });
                view.update(cx, |v, cx| v.edit(&op, cx));
            }
        };
        // One field set to what is typed, or taken out when it is emptied.
        let set = |key: &'static str| {
            let (put, fields) = (put.clone(), fields.clone());
            move |text: &str, _: &mut Window, cx: &mut App| {
                let mut fields = fields.clone();
                let value = match key {
                    _ if text.is_empty() => None,
                    "anim" => Some(text.split(',').map(|a| json!(a.trim())).collect::<Value>()),
                    _ if actions::NUMBERS.contains(&key) => match text.parse::<i64>() {
                        Ok(n) => Some(json!([n])),
                        Err(_) => {
                            return notifications::error(cx, "This is a whole number.", CHANNEL);
                        }
                    },
                    _ => Some(json!([text])),
                };
                match value {
                    Some(v) => fields.insert(key.into(), v),
                    None => fields.remove(key),
                };
                put(fields, cx);
            }
        };
        let gone = {
            let view = view.clone();
            cx.listener(move |this, _, _, cx| {
                let op = json!({ "op": "mapAction", "row": at });
                if view.update(cx, |v, cx| v.edit(&op, cx)).is_some() {
                    this.action = None;
                }
                cx.notify();
            })
        };
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .pt(px(6.))
                .child(
                    page::section_title(actions::first(fields, "node"))
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(
                    tip(
                        page::tool("map-action-gone", icons::TRASH, None, true, false),
                        "Delete this action",
                    )
                    .on_click(gone),
                )
                .into_any_element(),
        );
        let kinds = Kind::ALL;
        let names = kinds.iter().map(|k| k.label().into()).collect();
        let on = kinds.iter().position(|k| *k == kind);
        let turn = {
            let (put, fields, data) = (put.clone(), fields.clone(), data.clone());
            move |i: usize, _: &mut Window, cx: &mut App| {
                if kinds[i] != Kind::Other {
                    put(actions::turned(&fields, kinds[i], &data), cx);
                }
            }
        };
        out.push(
            labeled("The player", choice("map-action-kind", names, on, turn)).into_any_element(),
        );
        for (label, field, list) in [("Prompt", "bitmap", "icons"), ("Valve", "valve", "valves")] {
            let names: Vec<SharedString> = actions::names(data, list)
                .into_iter()
                .map(|n| n.to_owned().into())
                .collect();
            let now = actions::first(fields, field);
            let on = names.iter().position(|n| n.eq_ignore_ascii_case(&now));
            let enter = set(field);
            let input =
                self.fields
                    .text(format!("action/{at}/{field}"), &now, window, cx, set(field));
            let all = names.clone();
            let pick = choice(field, names, on, move |i, window, cx| {
                enter(&all[i], window, cx)
            });
            out.push(labeled(label, input).into_any_element());
            out.push(labeled("", pick).into_any_element());
        }
        for (label, field, about) in [
            (
                "Reach",
                "range",
                "How near the player has to be, in units: about 10.5 to a metre",
            ),
            (
                "Animations",
                "anim",
                "What MZANIM.ZAR plays for it, one after the other, with commas between",
            ),
            ("Words", "descriptor", "Words shown with the prompt"),
            (
                "Height",
                "elevation",
                "How far above or below it the player may stand",
            ),
            ("Team", "team", "Only this team can use it"),
            ("Points", "points", "What using it scores"),
        ] {
            let now = match field {
                "anim" => shown(fields.get(field).unwrap_or(&Value::Null)),
                _ => actions::first(fields, field),
            };
            let input =
                self.fields
                    .text(format!("action/{at}/{field}"), &now, window, cx, set(field));
            let line = div().id(field).child(labeled(label, input));
            out.push(tip(line, about).into_any_element());
        }
        for (label, field) in [
            ("Works only once", "one_shot"),
            ("TCM, as air strikes have", "tcm"),
        ] {
            let (put, fields) = (put.clone(), fields.clone());
            let on = fields.contains_key(field);
            let set = move |on: bool, _: &mut Window, cx: &mut App| {
                let mut fields = fields.clone();
                match on {
                    true => fields.insert(field.into(), json!([])),
                    false => fields.remove(field),
                };
                put(fields, cx);
            };
            out.push(tick(
                gpui_kit::ElementId::Name(format!("map-{field}").into()),
                label,
                on,
                set,
            ));
        }
        for w in actions::check(fields, data) {
            out.push(
                div()
                    .text_color(rgb(WARNING))
                    .text_size(px(12.))
                    .child(w)
                    .into_any_element(),
            );
        }
        out
    }

    // ── The mission ──────────────────────────────────────────────────────────

    /// A field of a mission table: `path` is where, `values` all it has, of which it shows the one at `at`.
    #[allow(clippy::too_many_arguments)]
    fn table_field(
        &mut self,
        table: &'static str,
        path: Value,
        values: Vec<Value>,
        at: usize,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::component::input::Input {
        let view = view.clone();
        let now = shown(&values[at]);
        let key = format!("{table}/{path}/{at}");
        self.fields.text(key, &now, window, cx, move |t, _, cx| {
            let mut values = values.clone();
            values[at] = typed(t, &values[at]);
            let op = json!({ "op": "mapTable", "table": table, "path": path, "values": values });
            view.update(cx, |v, cx| v.edit(&op, cx));
        })
    }

    fn text_field(
        &mut self,
        key: &str,
        texts: &Value,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let now = texts[key].as_str()?;
        let (view, name) = (view.clone(), key.to_owned());
        let input = self
            .fields
            .text(format!("text/{key}"), now, window, cx, move |t, _, cx| {
                let op = json!({ "op": "mapText", "key": name, "text": t });
                view.update(cx, |v, cx| v.edit(&op, cx));
            });
        Some(input.into_any_element())
    }

    fn mission_panel(
        &mut self,
        map: &Entity<Map>,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        let (Some(notes), Some(scene)) = (map.read(cx).notes.clone(), map.read(cx).scene.clone())
        else {
            return out;
        };
        let t = &notes.tables;
        if t["hasReader"] != true {
            let text = "The package has no READERM.ZAR, where a map's mission is.";
            return vec![page::muted(text).into_any_element()];
        }
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let join = |path: &Value, more: Value| {
            let mut path = list(path);
            path.push(more);
            Value::Array(path)
        };
        let objectives = list(&t["objectives"]);
        if !objectives.is_empty() {
            let mut s = section(format!("Objectives ({})", objectives.len()));
            for o in &objectives {
                let name = text(&o["name"]);
                let on = self.unfolded.as_deref() == Some(name);
                let title = t["texts"][name].as_str().unwrap_or(name).to_owned();
                s = s.child(self.fold(name, title, on, cx));
                if !on {
                    continue;
                }
                let texts = std::iter::once(&o["name"])
                    .chain(o["descriptions"].as_array().into_iter().flatten());
                for key in texts.map(text) {
                    s = s.children(self.text_field(key, &t["texts"], view, window, cx));
                }
                let at = list(&o["location"]);
                if at.len() == 2 {
                    let path = join(&o["path"], json!("LOCATION"));
                    let place = [0, 1].map(|k| {
                        self.table_field(
                            "hudobjectives.rdr",
                            path.clone(),
                            at.clone(),
                            k,
                            view,
                            window,
                            cx,
                        )
                    });
                    s = s.child(labeled("X, Z", row(place)));
                    if let [Some(x), Some(z)] = [0, 1].map(|k| at[k].as_f64()) {
                        let view = view.clone();
                        let button = page::tool(
                            "map-objective-go",
                            icons::TARGET,
                            Some("Go to It".into()),
                            true,
                            false,
                        );
                        let button = button.on_click(move |_, _, cx| {
                            view.update(cx, |v, cx| v.go_to(x as f32, z as f32, cx));
                        });
                        s = s.child(div().flex().child(button));
                    }
                }
                for (label, key) in [
                    ("Valve", "valve"),
                    ("Shown by", "displayValve"),
                    ("Failed by", "invalidValve"),
                    ("Nav points", "navPoints"),
                ] {
                    let v = shown(&o[key]);
                    if !v.is_empty() {
                        s = s.child(labeled(label, div().child(v)));
                    }
                }
            }
            out.push(s.into_any_element());
        }
        let actors = list(&t["actors"]);
        if !actors.is_empty() {
            let mut s = section(format!("Actors ({})", actors.len()));
            for a in &actors {
                out.extend(self.actor(a, &scene, view, &mut s, window, cx));
            }
            out.push(s.into_any_element());
        }
        out.extend(self.mission_settings(&notes, view, window, cx));
        out
    }

    /// A line that opens and closes what is under it.
    fn fold(&self, key: &str, title: String, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let name = key.to_owned();
        clickable(format!("map-fold-{key}").into(), on)
            .child(icon(
                if on {
                    icons::CHEVRON_DOWN
                } else {
                    icons::CHEVRON_RIGHT
                },
                px(12.),
            ))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.unfolded = (this.unfolded.as_ref() != Some(&name)).then(|| name.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    fn actor(
        &mut self,
        a: &Value,
        scene: &Scene,
        view: &Entity<Viewport>,
        s: &mut gpui_kit::Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let name = [&a["display"], &a["name"], &a["character"]["character"]].map(text);
        let title = name
            .into_iter()
            .find(|n| !n.is_empty())
            .unwrap_or("Actor")
            .to_owned();
        let key = format!("actor {}", a["row"]);
        let on = self.unfolded.as_deref() == Some(&key);
        s.extend([self.fold(&key, title, on, cx)]);
        if !on {
            return None;
        }
        let mut path = list(&a["path"]);
        let base = path.clone();
        path.push(json!("display"));
        if a["display"].is_string() {
            let values = vec![a["display"].clone()];
            let input = self.table_field("vehicles.rdr", json!(path), values, 0, view, window, cx);
            s.extend([labeled("Name", input).into_any_element()]);
        }
        let c = &a["character"];
        for (label, v) in [
            ("Kind", shown(&c["character"])),
            ("Model", shown(&c["model"])),
            ("Stands", shown(&c["stand"])),
            ("Teams", shown(&a["teams"])),
        ] {
            if !v.is_empty() {
                s.extend([labeled(label, div().min_w_0().truncate().child(v)).into_any_element()]);
            }
        }
        let weapons: Vec<_> = list(&c["weapons"])
            .iter()
            .map(|w| shown(&w["name"]))
            .collect();
        if !weapons.is_empty() {
            s.extend([labeled("Weapons", div().child(weapons.join(", "))).into_any_element()]);
        }
        let gear: Vec<_> = list(&c["gear"]).iter().map(|w| shown(&w["name"])).collect();
        if !gear.is_empty() {
            s.extend([labeled("Wears", div().child(gear.join(", "))).into_any_element()]);
        }
        for start in list(&a["starts"]) {
            let point = text(&start["point"]).to_owned();
            let there = scene
                .points
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(&point))
                .map(|p| p.name.clone());
            let view = view.clone();
            let line = clickable(format!("map-start-{key}-{point}").into(), false)
                .child(icon(icons::TARGET, px(12.)))
                .child(point)
                .children(
                    there
                        .is_none()
                        .then(|| div().text_color(rgb(WARNING)).child("no such point")),
                )
                .on_click(move |_, _, cx| {
                    if let Some(name) = there.clone() {
                        view.update(cx, |v, cx| {
                            v.select(vec![Pick::Point(name)], cx);
                            v.frame_selected(cx);
                        });
                    }
                });
            s.extend([line.into_any_element()]);
        }
        for ai in list(&a["ai"]) {
            if ai["value"].is_null() {
                continue;
            }
            let mut path = base.clone();
            path.extend([json!("ai_params"), ai["name"].clone()]);
            let input = self.table_field(
                "vehicles.rdr",
                json!(path),
                vec![ai["value"].clone()],
                0,
                view,
                window,
                cx,
            );
            s.extend([labeled(shown(&ai["name"]), input).into_any_element()]);
        }
        None
    }

    fn mission_settings(
        &mut self,
        notes: &Notes,
        view: &Entity<Viewport>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = &notes.tables;
        let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
        let mut out: Vec<AnyElement> = Vec::new();
        let m = &t["mission"];
        if m.is_object() {
            let mut s = section("Mission settings");
            s = s.children(self.text_field(text(&m["description"]), &t["texts"], view, window, cx));
            if !m["satchelTimer"].is_null() {
                let values = vec![m["satchelTimer"].clone()];
                let input = self.table_field(
                    "mission.rdr",
                    json!(["SATCHEL_TIMER"]),
                    values,
                    0,
                    view,
                    window,
                    cx,
                );
                s = s.child(labeled("Satchel timer", input));
            }
            for ai in list(&m["ai"]) {
                if ai["value"].is_null() {
                    continue;
                }
                let path = json!(["ai_params", ai["name"]]);
                let input = self.table_field(
                    "mission.rdr",
                    path,
                    vec![ai["value"].clone()],
                    0,
                    view,
                    window,
                    cx,
                );
                s = s.child(labeled(shown(&ai["name"]), input));
            }
            out.push(s.into_any_element());
            let weapons: Vec<_> = list(&m["valves"])
                .into_iter()
                .enumerate()
                .filter(|(_, v)| text(&v["name"]).to_lowercase().starts_with("enable_"))
                .collect();
            if !weapons.is_empty() {
                let mut s = section("Weapons there are");
                for (i, v) in weapons {
                    let on = v["value"].as_f64().is_some_and(|v| v != 0.);
                    let view = view.clone();
                    let set = move |on: bool, _: &mut Window, cx: &mut App| {
                        let op = json!({ "op": "mapTable", "table": "mission.rdr",
                            "path": ["Valves", i, "VALUE"], "values": [on as i32] });
                        view.update(cx, |v, cx| v.edit(&op, cx));
                    };
                    let name = text(&v["name"]);
                    let label = name.get(7..).unwrap_or(name).replace('_', " ");
                    s = s.child(tick(("map-weapon", i), label, on, set));
                }
                out.push(s.into_any_element());
            }
        }
        let w = &t["world"];
        if w.is_object() {
            let mut s = section("The world");
            let fog = &w["fog"];
            for (label, v) in [
                ("Ambient", shown(&w["ambient"])),
                ("Draws from, to", shown(&w["clip"])),
                (
                    "Fog from, to",
                    if fog["enabled"] == true {
                        shown(&fog["range"])
                    } else {
                        "off".into()
                    },
                ),
                ("Fog colour", shown(&fog["rgb"])),
                ("Night", shown(&w["nightMission"])),
                ("Extents from", shown(&t["extents"]["min"])),
                ("Extents to", shown(&t["extents"]["max"])),
            ] {
                if !v.is_empty() {
                    s = s.child(labeled(label, div().child(v)));
                }
            }
            for l in list(&w["lights"]) {
                let about = format!("{} from {}", shown(&l["rgb"]), shown(&l["dir"]));
                s = s.child(labeled(shown(&l["name"]), div().child(about)));
            }
            out.push(s.into_any_element());
        }
        out
    }

    // ── The edits ────────────────────────────────────────────────────────────
}

/// The edits made of a package; a click on one goes back or forward to it.
pub fn history(map: &Entity<Map>, cx: &App) -> Vec<AnyElement> {
    let m = map.read(cx);
    let (steps, done) = m.session.steps();
    let mut out = vec![
        page::muted(
            m.session
                .path()
                .file_name()
                .map(Path::new)
                .unwrap_or(Path::new(""))
                .display()
                .to_string(),
        )
        .into_any_element(),
    ];
    let first = std::iter::once("As it was opened");
    for (i, step) in first.chain(steps).enumerate() {
        let map = map.clone();
        let line = clickable(format!("map-step-{i}").into(), i == done)
            .child(icon(
                if i == 0 {
                    icons::FOLDER_OPENED
                } else {
                    icons::EDIT
                },
                px(12.),
            ))
            .child(div().flex_1().min_w_0().truncate().child(step.to_owned()));
        let line = if i > done { line.opacity(0.5) } else { line };
        out.push(
            line.on_click(move |_, _, cx| {
                if let Err(e) = map.update(cx, |m, cx| m.go_to_step(i, cx)) {
                    notifications::error(cx, e, CHANNEL);
                }
            })
            .into_any_element(),
        );
    }
    out
}
