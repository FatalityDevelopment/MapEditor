//! The features: each puts itself into the workbench through the registries in `platform`.

pub mod map_editor;
pub mod mcp;
mod mcp_app;
mod output;
pub mod settings;
mod workbench_actions;

use gpui_kit::App;

pub fn activate_contributions(cx: &mut App) {
    settings::activate(cx);
    workbench_actions::activate(cx);
    output::activate(cx);
    map_editor::activate(cx);
    // After every feature registered its containers.
    workbench_actions::activate_container_commands(cx);
}
