//! Disc images (ISO 9660): the files on one, their bytes, and copies of it with some of its files changed. A changed
//! file that fits the sectors it had stays where it is; one that grew goes to the end of the image and its directory
//! records point there. The console and its emulators find files through the ISO 9660 tree; a UDF tree, when the image
//! has one, still tells of the old files, which is said.

use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use crate::{
    Res,
    bytes::{slice, u32},
    store::Content,
};

pub const SECTOR: u64 = 2048;
/// What a disc with a single layer holds.
const SINGLE_LAYER: u64 = 4_700_372_992;
/// Directories are not deeper, nor larger, than this.
const DEEPEST: usize = 16;
const LARGEST_DIRECTORY: u32 = 1 << 24;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Its folders and name in capitals, with `/` between: `RUN/SP/M51/M51.ZDB`.
    pub path: String,
    pub sector: u32,
    pub size: u32,
    /// Where the directory records that point at it are in the image.
    records: Vec<u64>,
}

pub struct Disc {
    pub path: PathBuf,
    /// By path.
    pub files: Vec<Entry>,
}

fn round(n: u64) -> u64 {
    n.div_ceil(SECTOR) * SECTOR
}

fn read_at(f: &mut File, at: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut out = vec![0; len];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut out)?;
    Ok(out)
}

/// How a path is looked for on a disc.
pub fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.trim_matches('/').to_uppercase()
}

struct Walk<'a> {
    f: &'a mut File,
    found: Vec<Entry>,
}

impl Walk<'_> {
    fn folder(&mut self, sector: u32, size: u32, path: &str, depth: usize) -> Res<()> {
        if depth > DEEPEST || size > LARGEST_DIRECTORY {
            return Ok(());
        }
        let start = sector as u64 * SECTOR;
        let d = read_at(self.f, start, size as usize)
            .map_err(|e| format!("A folder of the disc cannot be read: {e}"))?;
        let mut at = 0;
        while at < d.len() {
            let len = d[at] as usize;
            if len == 0 {
                // Records do not go over the end of a sector.
                at = (at / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            let Ok(record) = slice(&d, at, len.max(34)) else {
                break;
            };
            let Ok(name) = slice(record, 33, record[32] as usize) else {
                break;
            };
            if !matches!(name, [0] | [1]) {
                // Joliet's names have two bytes a letter.
                let text = match name {
                    [0, _, ..] if name.len().is_multiple_of(2) => {
                        let wide = name.as_chunks::<2>().0.iter();
                        let wide: Vec<u16> = wide.map(|c| u16::from_be_bytes(*c)).collect();
                        String::from_utf16_lossy(&wide)
                    }
                    _ => String::from_utf8_lossy(name).into_owned(),
                };
                let text = text.split(';').next().unwrap_or_default();
                let text = text.trim_end_matches('.').to_uppercase();
                let path = match path {
                    "" => text,
                    p => format!("{p}/{text}"),
                };
                let (sector, size) = (u32(record, 2)?, u32(record, 10)?);
                if record[25] & 2 != 0 {
                    self.folder(sector, size, &path, depth + 1)?;
                } else {
                    self.found.push(Entry {
                        path,
                        sector,
                        size,
                        records: vec![start + at as u64],
                    });
                }
            }
            at += len;
        }
        Ok(())
    }
}

impl Disc {
    pub fn open(path: &Path) -> Res<Self> {
        let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
        let mut f = File::open(path).map_err(fail)?;
        let mut files: Vec<Entry> = Vec::new();
        let mut others = Vec::new();
        for volume in 16..64 {
            let Ok(d) = read_at(&mut f, volume * SECTOR, SECTOR as usize) else {
                break;
            };
            if &d[1..6] != b"CD001" || d[0] == 255 {
                break;
            }
            if !matches!(d[0], 1 | 2) {
                continue;
            }
            let mut walk = Walk {
                f: &mut f,
                found: Vec::new(),
            };
            walk.folder(u32(&d, 158)?, u32(&d, 166)?, "", 0)?;
            match d[0] {
                1 => files = walk.found,
                _ => others = walk.found,
            }
        }
        if files.is_empty() {
            return Err(format!("{} is not a disc image.", path.display()));
        }
        let by_place: HashMap<u32, usize> = files
            .iter()
            .enumerate()
            .rev()
            .map(|(i, f)| (f.sector, i))
            .collect();
        for o in others {
            if let Some(i) = by_place.get(&o.sector) {
                files[*i].records.extend(o.records);
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            path: path.to_owned(),
            files,
        })
    }

    pub fn find(&self, path: &str) -> Option<&Entry> {
        let path = plain(path);
        let at = self.files.binary_search_by(|f| f.path.as_str().cmp(&path));
        at.ok().map(|i| &self.files[i])
    }

    /// A part of a file, as much as there is of it.
    pub fn read_part(&self, e: &Entry, at: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let len = (e.size as u64).saturating_sub(at).min(len as u64) as usize;
        let mut f = File::open(&self.path)?;
        read_at(&mut f, e.sector as u64 * SECTOR + at, len)
    }

    /// The console it is for, by its short name.
    pub fn console(&self) -> &'static str {
        match self.files.iter().any(|f| f.path.starts_with("PSP_GAME/")) {
            true => "psp",
            false => "ps2",
        }
    }

    /// The game's name, or its number, as far as what is on the disc tells.
    pub fn game(&self) -> &str {
        let has = |p: &str| self.find(p).is_some();
        if has("SWBFRONT.ELF") {
            return "Star Wars: Battlefront";
        }
        if has("MODELS/GTA3.IMG") {
            return "GTA: San Andreas";
        }
        const NUMBERS: [&str; 4] = ["SLUS_", "SCUS_", "SLES_", "SCES_"];
        let program = |f: &&Entry| NUMBERS.iter().any(|n| f.path.starts_with(n));
        match self.files.iter().find(program).map(|f| f.path.as_str()) {
            Some("SCUS_971.34") => "SOCOM: U.S. Navy SEALs (SCUS_971.34)",
            Some("SCUS_972.75") => "SOCOM II: U.S. Navy SEALs (SCUS_972.75)",
            Some("SCUS_974.74") => "SOCOM 3: U.S. Navy SEALs (SCUS_974.74)",
            Some("SCUS_975.45") => "SOCOM: U.S. Navy SEALs Combined Assault (SCUS_975.45)",
            Some(number) => number,
            None if has("PSP_GAME/PARAM.SFO") => "A PSP game",
            None => "Unknown",
        }
    }
}

/// What writing a copy of a disc did.
#[derive(Debug, PartialEq)]
pub struct Patched {
    pub path: PathBuf,
    /// The files that were changed, and whether they had to move to the end.
    pub files: Vec<(String, bool)>,
    pub warnings: Vec<String>,
}

/// A number as directory records have it, its lowest byte first and then its highest.
fn both(v: u32) -> [u8; 8] {
    let (a, b) = (v.to_le_bytes(), v.to_be_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]]
}

/// Writes `to`, a copy of the disc `from` with other bytes in some of its files. A copy that fails is not kept.
pub fn patch(from: &Path, to: &Path, changes: &[(String, Content)]) -> Res<Patched> {
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    if same(from, to) {
        return Err(
            "Write the changed disc to a new file, not over the disc it is made from.".into(),
        );
    }
    let disc = Disc::open(from)?;
    let mut plan = Vec::new();
    for (path, data) in changes {
        let e = disc
            .find(path)
            .ok_or_else(|| format!("{path} is not on {}.", from.display()))?;
        if data.size() > u32::MAX as u64 {
            return Err(format!("{path} is too large for a disc."));
        }
        plan.push((e, data));
    }
    let fail = |e: std::io::Error| format!("{} could not be written: {e}", to.display());
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut name = to.file_name().unwrap_or_default().to_owned();
    name.push(".tmp");
    let part = to.with_file_name(name);
    let write = || -> std::io::Result<_> {
        std::fs::copy(from, &part)?;
        let mut f = File::options().read(true).write(true).open(&part)?;
        let put = |f: &mut File, at: u64, d: &[u8]| -> std::io::Result<()> {
            f.seek(SeekFrom::Start(at))?;
            f.write_all(d)
        };
        let mut end = round(std::fs::metadata(&part)?.len());
        let mut files = Vec::new();
        for (e, data) in &plan {
            let (room, len) = (round(e.size as u64), data.size());
            let moved = len > room;
            let at = if moved { end } else { e.sector as u64 * SECTOR };
            let own = |c: &Content| match c {
                Content::Patched { from: file, .. } => {
                    let there = crate::store::split(file);
                    there.is_some_and(|(image, inside)| inside == e.path && same(&image, from))
                }
                Content::Whole(_) => false,
            };
            // The copy of the disc has the rest of the file already.
            if !moved && own(data) {
                data.write_parts(&mut f, at)?;
            } else {
                data.write_to(&mut f, at)?;
            }
            // Nothing of the old file stays behind the new one.
            let rest = if moved { round(len) } else { room } - len;
            put(&mut f, at + len, &vec![0; rest as usize])?;
            if moved {
                end = at + round(len);
            }
            for r in &e.records {
                put(&mut f, r + 2, &both((at / SECTOR) as u32))?;
                put(&mut f, r + 10, &both(len as u32))?;
            }
            files.push((e.path.clone(), moved));
        }
        put(&mut f, 16 * SECTOR + 80, &both((end / SECTOR) as u32))?;
        f.set_len(end)?;
        f.sync_all()?;
        let udf = (16..32).any(|s| {
            let id = read_at(&mut f, s * SECTOR + 1, 5).unwrap_or_default();
            [&b"NSR02"[..], b"NSR03", b"BEA01"].contains(&&*id)
        });
        Ok((files, end, udf))
    };
    let made = write().and_then(|made| std::fs::rename(&part, to).map(|()| made));
    let (files, size, udf) = made.map_err(|e| {
        let _ = std::fs::remove_file(&part);
        fail(e)
    })?;
    let mut warnings = Vec::new();
    if udf && files.iter().any(|f| f.1) {
        warnings.push(
            "The disc also has a UDF file system, which still lists the files that moved at their old places. The \
             console and its emulators read the other one."
                .into(),
        );
    }
    if size > SINGLE_LAYER {
        warnings.push(format!(
            "The copy has {} MB, more than a single-layer DVD holds. An emulator can run it.",
            size >> 20
        ));
    }
    Ok(Patched {
        path: to.to_owned(),
        files,
        warnings,
    })
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use super::*;

    /// A disc image with these files, listed twice as discs with long names do.
    pub fn disc(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        const S: usize = SECTOR as usize;
        let mut folders: Vec<String> = vec![String::new()];
        for (path, _) in files {
            for (i, _) in path.match_indices('/') {
                if !folders.iter().any(|f| *f == path[..i]) {
                    folders.push(path[..i].to_owned());
                }
            }
        }
        // The volumes, both trees with a sector for each folder, then the files.
        let trees = 20;
        let first = trees + 2 * folders.len();
        let mut places = Vec::new();
        let mut at = first;
        for (_, d) in files {
            places.push(at);
            at += d.len().div_ceil(S).max(1);
        }
        let mut out = vec![0; at * S];
        let record = |name: &[u8], sector: usize, size: usize, folder: bool| {
            let mut r = vec![0; 33];
            r[2..10].copy_from_slice(&both(sector as u32));
            r[10..18].copy_from_slice(&both(size as u32));
            r[25] = if folder { 2 } else { 0 };
            r[32] = name.len() as u8;
            r.extend(name);
            if !r.len().is_multiple_of(2) {
                r.push(0);
            }
            r[0] = r.len() as u8;
            r
        };
        for wide in [false, true] {
            let named = |n: &str| -> Vec<u8> {
                match wide {
                    true => n.encode_utf16().flat_map(u16::to_be_bytes).collect(),
                    false => n.bytes().collect(),
                }
            };
            let base = trees + if wide { folders.len() } else { 0 };
            let within = |path: &str, folder: &str| match path.rsplit_once('/') {
                Some((f, n)) => (f == folder).then(|| n.to_owned()),
                None => folder.is_empty().then(|| path.to_owned()),
            };
            for (i, folder) in folders.iter().enumerate() {
                let mut d = record(&[0], base + i, S, true);
                d.extend(record(&[1], base, S, true));
                for (k, f) in folders.iter().enumerate().skip(1) {
                    if let Some(n) = within(f, folder) {
                        d.extend(record(&named(&n), base + k, S, true));
                    }
                }
                for ((path, data), place) in files.iter().zip(&places) {
                    if let Some(n) = within(path, folder) {
                        d.extend(record(&named(&format!("{n};1")), *place, data.len(), false));
                    }
                }
                out[(base + i) * S..][..d.len()].copy_from_slice(&d);
            }
            let volume = &mut out[(16 + wide as usize) * S..][..S];
            volume[0] = 1 + wide as u8;
            volume[1..6].copy_from_slice(b"CD001");
            volume[80..88].copy_from_slice(&both(at as u32));
            volume[156..190].copy_from_slice(&record(&[0], base, S, true));
        }
        out[18 * S] = 255;
        out[18 * S + 1..18 * S + 6].copy_from_slice(b"CD001");
        for ((_, d), place) in files.iter().zip(places) {
            out[place * S..][..d.len()].copy_from_slice(d);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    #[test]
    fn a_copy_has_the_changed_files() {
        let dir = Folder::new("disc");
        let iso = dir.0.join("game.iso");
        let made = sample::disc(&[
            ("SYSTEM.CNF", b"BOOT2 = cdrom0".to_vec()),
            ("RUN/SP/M51/M51.ZDB", vec![7; 3000]),
            ("RUN/READERC.ZAR", vec![9; 2048]),
        ]);
        std::fs::write(&iso, &made).unwrap();
        let disc = Disc::open(&iso).unwrap();
        let paths: Vec<_> = disc.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["RUN/READERC.ZAR", "RUN/SP/M51/M51.ZDB", "SYSTEM.CNF"]
        );
        let map = disc.find("run\\sp\\m51\\m51.zdb").unwrap();
        assert_eq!(map.records.len(), 2);
        assert_eq!(disc.read_part(map, 2990, 50).unwrap(), [7; 10]);

        // One that fits its two sectors, and one that needs more than its one.
        let to = dir.0.join("new.iso");
        let changes = [
            ("RUN/SP/M51/M51.ZDB".to_owned(), vec![1; 4000].into()),
            ("run/readerc.zar".to_owned(), vec![2; 2049].into()),
        ];
        let done = patch(&iso, &to, &changes).unwrap();
        let expected = [
            ("RUN/SP/M51/M51.ZDB".into(), false),
            ("RUN/READERC.ZAR".into(), true),
        ];
        assert_eq!(done.files, expected);
        let new = Disc::open(&to).unwrap();
        for (path, data) in &changes {
            let e = new.find(path).unwrap();
            let Content::Whole(data) = data else {
                panic!("{path} is whole")
            };
            assert_eq!(new.read_part(e, 0, 1 << 20).unwrap(), **data);
            assert_eq!(e.records.len(), 2);
        }
        assert_eq!(new.find("RUN/SP/M51/M51.ZDB").unwrap().sector, map.sector);
        let size = std::fs::metadata(&to).unwrap().len();
        assert_eq!(size, made.len() as u64 + 2 * SECTOR);
        assert_eq!(std::fs::read(&iso).unwrap(), made);

        assert!(patch(&iso, &iso, &changes).is_err());
        let other = [("RUN/NONE".to_owned(), vec![].into())];
        assert!(patch(&iso, &dir.0.join("c.iso"), &other).is_err());
        assert!(!dir.0.join("c.iso").exists());
        assert!(Disc::open(&dir.zdb()).is_err());
    }
}
