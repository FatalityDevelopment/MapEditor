//! The Welcome page: what there is to open, and what was open last. It shows when MapEditor starts with nothing to open.

use std::sync::Arc;

use gpui_kit::{
    AnyElement, AppContext, Context, Image, ImageFormat, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, img, px,
};

use super::{OPEN, OPEN_ASSET_FOLDER, OPEN_ASSETS, OPEN_FOLDER, recent};
use crate::{
    base::icons::{self, Glyph, icon16},
    platform::{
        commands,
        contributions::{self, EditorInput, EditorInstance},
    },
    theme,
    workbench::{editors, page, parts::command_tooltip},
};

const WELCOME: &str = "mapEditor.welcome";
/// The most recent ones it shows; Open Recent… has the rest.
const SHOWN: usize = 10;

struct Welcome {
    logo: Arc<Image>,
}

pub fn register(cx: &mut gpui_kit::App) {
    contributions::register_editor_type(cx, WELCOME, |_, _, cx| {
        let logo = include_bytes!("../../../assets/mapeditor-icon.png").to_vec();
        EditorInstance::new(cx.new(|_| Welcome {
            logo: Arc::new(Image::from_bytes(ImageFormat::Png, logo)),
        }))
    });
}

pub fn show(window: &mut Window, cx: &mut gpui_kit::App) {
    let input = EditorInput {
        type_id: WELCOME,
        resource: "welcome".into(),
        title: "Welcome".into(),
        icon: icons::HOME,
        description: None,
    };
    editors::open_editor(input, true, window, cx);
}

fn start(glyph: Glyph, label: &'static str, command: &'static str, main: bool) -> AnyElement {
    page::tool(command, glyph, Some(label.into()), true, main)
        .h(px(30.))
        .px(px(12.))
        .gap(px(6.))
        .tooltip(command_tooltip(label, command))
        .on_click(move |_, window, cx| commands::execute(command, window, cx))
        .into_any_element()
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = recent::list()
            .into_iter()
            .take(SHOWN)
            .enumerate()
            .map(|(i, r)| {
                let (name, place) = r.name_and_place(cx);
                let group: SharedString = format!("recent-{i}").into();
                div()
                    .id(group.clone())
                    .group(group.clone())
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(3.))
                    .cursor_pointer()
                    .child(icon16(icons::HISTORY).text_color(theme::text_link()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme::text_link())
                            .group_hover(group, |s| s.underline())
                            .child(name),
                    )
                    .child(page::muted(place).min_w_0().truncate())
                    .on_click(move |_, window, cx| super::open_in(&r.editor, &r.path, window, cx))
            })
            .collect();
        let recent = match rows.is_empty() {
            true => page::muted("What you open is listed here.").into_any_element(),
            false => div().children(rows).into_any_element(),
        };
        div().id("welcome").size_full().overflow_y_scroll().child(
            div()
                .mx_auto()
                .w_full()
                .max_w(px(820.))
                .p(px(40.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .child(img(self.logo.clone()).flex_none().size(px(56.)))
                        .child(
                            div()
                                .child(div().text_size(px(26.)).child("MapEditor"))
                                .child(page::muted(
                                    "Maps, models, textures and animations of the SOCOM games, Star Wars: Battlefront and GTA: San Andreas.",
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .mt(px(16.))
                        .child(start(icons::GLOBE, "Open Map", OPEN, true))
                        .child(start(icons::LIBRARY, "Open Disc or File", OPEN_ASSETS, false))
                        .child(start(icons::FOLDER_OPENED, "Open Map Folder", OPEN_FOLDER, false))
                        .child(start(
                            icons::FOLDER_OPENED,
                            "Open Asset Folder",
                            OPEN_ASSET_FOLDER,
                            false,
                        )),
                )
                .child(page::section_title("Recent").mt(px(20.)))
                .child(recent),
        )
    }
}
