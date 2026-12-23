//! MapEditor: the maps, models, textures and animations of the SOCOM games and others, drawn with GPUI (Zed's UI
//! framework) in one process.
//!
//! `base` has no workbench knowledge, `platform` holds the registries, `workbench` renders what is registered, and
//! every feature lives in `contrib`. The file formats, the edits and the 3D renderer are the crate `map-editor`.
//!
//! It is a program of its own (`main.rs`), and a library: Code Designer Studio has the editor in its own window. It
//! gives a [`platform::host::Host`] to `contrib::map_editor::activate_in`, then takes over what the editor registered.

pub mod base;
pub mod contrib;
pub mod platform;
pub mod theme;
pub mod workbench;
