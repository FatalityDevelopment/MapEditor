//! Writing a package without leaving it half written: the bytes go beside the file first, then take its place. The file
//! that was there is kept once as `<name>.bak`, so the backup stays the original.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use crate::{Res, store::Content};

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(ending);
    path.with_file_name(name)
}

pub fn write(path: &Path, bytes: &[u8], backup: bool) -> Res<()> {
    write_with(path, backup, |f| f.write_all(bytes))
}

/// The same for what is not all in memory.
pub fn write_content(path: &Path, content: &Content, backup: bool) -> Res<()> {
    write_with(path, backup, |f| content.write_to(f, 0))
}

fn write_with(
    path: &Path,
    backup: bool,
    put: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Res<()> {
    let fail = |e: std::io::Error| format!("{} could not be written: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    let bak = beside(path, ".bak");
    if backup && path.is_file() && !bak.exists() {
        fs::copy(path, bak).map_err(fail)?;
    }
    let new = beside(path, ".tmp");
    let written = fs::File::create(&new)
        .and_then(|mut f| put(&mut f).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&new, path));
    written.map_err(|e| {
        let _ = fs::remove_file(&new);
        fail(e)
    })
}
