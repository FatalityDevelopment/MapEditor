//! The instructions of the game's effects, with fields for what can be changed.

use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement, SharedString, Styled, Window, div, px, rgb,
};
use map_editor::zipper::effects::{Argument, Instruction};
use serde_json::{Value, json};

use super::fields::{Fields, labeled, row, tick};
use crate::workbench::page;

/// What makes an edit.
pub type Edit = Rc<dyn Fn(Value, &mut App)>;

/// One instruction of an effect. `edit` makes the edits its fields ask for.
pub fn instruction(
    fields: &mut Fields,
    effect: &str,
    i: &Instruction,
    edit: &Edit,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let mut d = div()
        .flex()
        .flex_col()
        .gap(px(3.))
        .pl(px(8. * i.depth.min(8) as f32));
    let texts = i.fields.iter().filter_map(|(f, a)| match a {
        Argument::Text(t) => Some(format!("{} {t}", f.name)),
        _ if f.fixed || f.name == "flags" => None,
        _ => None,
    });
    let about = texts.collect::<Vec<_>>().join(", ");
    d = d.child(
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .text_size(px(12.))
            .child(div().text_color(rgb(0x9CDCFE)).child(i.name()))
            .child(page::muted(about).text_size(px(12.))),
    );
    let set = |field: &'static str| {
        let (edit, effect, at) = (edit.clone(), effect.to_owned(), i.at);
        move |value: Value, cx: &mut App| {
            let op = json!({
                "op": "setEffectField", "effect": effect, "offset": at, "field": field, "value": value,
            });
            edit(op, cx)
        }
    };
    for (f, a) in &i.fields {
        if f.fixed || f.name == "flags" {
            continue;
        }
        let id = format!("fx/{effect}/{}/{}", i.at, f.name);
        let set = set(f.name);
        let field = match a {
            Argument::Text(_) => continue,
            Argument::Flag(on) => tick(SharedString::from(id), "", *on, move |on, _, cx| {
                set(on.into(), cx)
            }),
            Argument::Vector(values) => {
                let set = std::rc::Rc::new(set);
                let each = (0..3).map(|k| {
                    let (set, values) = (set.clone(), *values);
                    let id = format!("{id}/{k}");
                    fields.number(id, values[k], window, cx, move |to, _, cx| {
                        let mut values = values;
                        values[k] = to;
                        set(json!(values), cx)
                    })
                });
                row(each.collect::<Vec<_>>()).into_any_element()
            }
            Argument::Int(v) => {
                let of = *v as f32;
                let set =
                    move |to: f32, _: &mut Window, cx: &mut App| set(json!(to.round() as i64), cx);
                fields.number(id, of, window, cx, set).into_any_element()
            }
            Argument::Float(v) => {
                let set = move |to: f32, _: &mut Window, cx: &mut App| set(json!(to), cx);
                fields.number(id, *v, window, cx, set).into_any_element()
            }
        };
        d = d.child(labeled(f.name, field));
    }
    d.into_any_element()
}
