//! The Map Editor without its user interface: Zipper Interactive's file formats (SOCOM II's packages), edits on them
//! with undo, saving, and a renderer. Nothing here knows GPUI, so it builds and tests quickly.

pub mod actions;
pub mod arrange;
pub mod bytes;
pub mod ca;
pub mod convert;
pub mod crowd;
pub mod disc;
pub mod ftb3;
pub mod gizmo;
pub mod gta;
pub mod guest;
pub mod matrix;
pub mod media;
pub mod mesh;
pub mod models;
pub mod ops;
pub mod people;
pub mod picture;
pub mod places;
pub mod prefabs;
pub mod radar;
pub mod records;
pub mod recovery;
pub mod render;
pub mod safe_file;
pub mod scene;
pub mod sculpt;
pub mod session;
pub mod stage;
pub mod store;
pub mod swbf;
pub mod uvs;
pub mod weights;
pub mod zipper;

#[cfg(any(test, feature = "fixture"))]
pub mod fixture;

/// What went wrong is a sentence for the person who asked.
pub type Res<T> = Result<T, String>;
