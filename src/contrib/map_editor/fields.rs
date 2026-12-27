//! The inputs, choices and ticks of the editors' panels. A panel says what a field shows and what to do with what is
//! typed; the input itself is kept from one drawing to the next by its key.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui_kit::{
    AnyElement, App, AppContext, Div, ElementId, Entity, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    component::{
        Sizable,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu, PopupMenuItem},
        tooltip::Tooltip,
    },
    div, px,
};

use crate::{theme, workbench::page};

type Enter = Rc<dyn Fn(&str, &mut Window, &mut App)>;

struct Kept {
    state: Entity<InputState>,
    /// What the panel said it shows, last.
    shown: Rc<RefCell<String>>,
    enter: Rc<RefCell<Enter>>,
    /// Drawings since it was in one.
    idle: usize,
    _typed: Subscription,
}

#[derive(Default)]
pub struct Fields(HashMap<String, Kept>);

/// Hands on what was typed, unless it is what the input showed.
fn take(
    state: &Entity<InputState>,
    shown: &RefCell<String>,
    enter: &RefCell<Enter>,
    window: &mut Window,
    cx: &mut App,
) {
    let text = state.read(cx).value().trim().to_owned();
    if text == *shown.borrow() {
        return;
    }
    shown.replace(text.clone());
    let enter = enter.borrow().clone();
    enter(&text, window, cx);
    window.refresh();
}

/// A number as the panels write it.
pub fn number(v: f32) -> String {
    let text = format!("{v:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0" } else { text }.to_owned()
}

impl Fields {
    /// To be called before a panel is drawn: forgets the inputs of panels long gone.
    pub fn begin(&mut self) {
        self.0.retain(|_, k| {
            k.idle += 1;
            k.idle < 8
        });
    }

    /// Takes what is typed in the inputs whose keys begin with `keys`, for a button that uses them: it may be clicked
    /// before the input is told that it was left.
    pub fn settle(&self, keys: &str, window: &mut Window, cx: &mut App) {
        for (_, k) in self.0.iter().filter(|(key, _)| key.starts_with(keys)) {
            take(&k.state, &k.shown, &k.enter, window, cx);
        }
    }

    /// An input that shows `value`. `enter` gets what was typed instead, on Enter or when the input is left. When the
    /// value stays as it was, the input goes back to it. The key has to be another one for another thing.
    pub fn text(
        &mut self,
        key: impl Into<String>,
        value: &str,
        window: &mut Window,
        cx: &mut App,
        enter: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Input {
        let enter: Enter = Rc::new(enter);
        let kept = self.0.entry(key.into()).or_insert_with(|| {
            let first = value.to_owned();
            let state = cx.new(|cx| InputState::new(window, cx).default_value(first.clone()));
            let shown = Rc::new(RefCell::new(first));
            let handler = Rc::new(RefCell::new(enter.clone()));
            let (was, run) = (shown.clone(), handler.clone());
            let typed = window.subscribe(&state, cx, move |state, e: &InputEvent, window, cx| {
                if !matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    return;
                }
                take(&state, &was, &run, window, cx);
            });
            Kept {
                state,
                shown,
                enter: handler,
                idle: 0,
                _typed: typed,
            }
        });
        kept.idle = 0;
        kept.enter.replace(enter);
        if *kept.shown.borrow() != value {
            kept.shown.replace(value.to_owned());
            let value = value.to_owned();
            kept.state
                .update(cx, |s, cx| s.set_value(value, window, cx));
        }
        Input::new(&kept.state).small()
    }

    /// An input for a number. What is not one is not taken.
    pub fn number(
        &mut self,
        key: impl Into<String>,
        value: f32,
        window: &mut Window,
        cx: &mut App,
        enter: impl Fn(f32, &mut Window, &mut App) + 'static,
    ) -> Input {
        let enter = move |text: &str, window: &mut Window, cx: &mut App| {
            if let Ok(v) = text.parse::<f32>()
                && v.is_finite()
            {
                enter(v, window, cx);
            }
        };
        self.text(key, &number(value), window, cx, enter)
    }
}

/// A name with what it is of beside it.
pub fn labeled(label: impl Into<SharedString>, field: impl IntoElement) -> Div {
    let label = label.into();
    let name = label.clone();
    div()
        .debug_selector(move || format!("field-{name}"))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(page::muted(label).w(px(74.)).flex_none().text_size(px(12.)))
        .child(div().flex_1().min_w_0().child(field))
}

/// Inputs side by side.
pub fn row(fields: impl IntoIterator<Item = Input>) -> Div {
    let each = |f| div().flex_1().min_w_0().child(f);
    div()
        .flex()
        .gap(px(4.))
        .children(fields.into_iter().map(each))
}

/// One of several: `options` are the names, `on` the one it is, `pick` gets the place of another.
pub fn choice(
    id: impl Into<ElementId>,
    options: Vec<SharedString>,
    on: Option<usize>,
    pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label = on
        .and_then(|i| options.get(i).cloned())
        .unwrap_or_else(|| "Choose…".into());
    let pick = Rc::new(pick);
    page::picker(id, label)
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu.scrollable(options.len() > 16);
            for (i, name) in options.iter().enumerate() {
                let pick = pick.clone();
                menu = menu.item(
                    PopupMenuItem::new(name.clone())
                        .checked(on == Some(i))
                        .on_click(move |_, window, cx| pick(i, window, cx)),
                );
            }
            menu
        })
        .into_any_element()
}

pub fn tick(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
    set: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .child(page::check(on, false))
        .child(label.into())
        .on_click(move |_, window, cx| set(!on, window, cx))
        .into_any_element()
}

pub fn tip(d: gpui_kit::Stateful<Div>, text: impl Into<SharedString>) -> gpui_kit::Stateful<Div> {
    let text = text.into();
    d.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}

/// A named part of a panel.
pub fn section(title: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .pt(px(6.))
        .child(page::section_title(title).text_size(px(12.)))
}

/// The names of a panel's parts across its top.
pub fn tabs<T: Copy + PartialEq + 'static>(
    all: &[(T, &'static str)],
    on: T,
    pick: impl Fn(T, &mut App) + 'static,
) -> Div {
    let pick = Rc::new(pick);
    let one = |(to, label): &(T, &'static str)| {
        let (to, pick) = (*to, pick.clone());
        div()
            .id(*label)
            .px(px(6.))
            .py(px(4.))
            .cursor_pointer()
            .border_b_1()
            .border_color(if to == on {
                theme::focus_border()
            } else {
                gpui_kit::rgba(0)
            })
            .text_color(if to == on {
                theme::panel_title_active_fg()
            } else {
                theme::panel_title_inactive_fg()
            })
            .child(*label)
            .on_click(move |_, _, cx| pick(to, cx))
    };
    div()
        .flex()
        .flex_none()
        .px(px(6.))
        .children(all.iter().map(one))
}

/// A panel on the right, with its parts one below the other.
pub fn panel(id: &'static str, tabs: Div, body: Vec<AnyElement>) -> Div {
    div()
        .w(px(290.))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .border_l_1()
        .border_color(theme::widget_border())
        .child(tabs)
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(12.))
                .children(body),
        )
}
