//! What Grand Theft Auto's files are made of: RenderWare's nested pieces, the archives they are in, and the lists of
//! text that say what they are. Numbers past the end of the data read as 0, as a file can be cut short.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::{
    Res,
    bytes::{latin1_all, put_u32},
    store,
};

pub fn word(d: &[u8], at: usize) -> u32 {
    let own = at.checked_add(4).and_then(|end| d.get(at..end));
    own.map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn number(d: &[u8], at: usize) -> i32 {
    word(d, at) as i32
}

pub fn half(d: &[u8], at: usize) -> u16 {
    let own = at.checked_add(2).and_then(|end| d.get(at..end));
    own.map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn long(d: &[u8], at: usize) -> u64 {
    word(d, at) as u64 | (word(d, at + 4) as u64) << 32
}

pub fn real(d: &[u8], at: usize) -> f32 {
    f32::from_bits(word(d, at))
}

pub fn reals<const N: usize>(d: &[u8], at: usize) -> [f32; N] {
    std::array::from_fn(|k| real(d, at + 4 * k))
}

/// The text of a field, up to its first zero.
pub fn text(d: &[u8], at: usize, len: usize) -> String {
    let end = at.saturating_add(len).min(d.len());
    let own = d.get(at..end).unwrap_or_default();
    let own = own.split(|b| *b == 0).next().unwrap_or_default();
    latin1_all(own)
}

// -- pieces

pub const STRUCT: u32 = 0x01;
pub const STRING: u32 = 0x02;
pub const EXTENSION: u32 = 0x03;
pub const TEXTURE: u32 = 0x06;
pub const MATERIAL: u32 = 0x07;
pub const MATERIALS: u32 = 0x08;
pub const FRAMES: u32 = 0x0E;
pub const GEOMETRY: u32 = 0x0F;
pub const CLUMP: u32 = 0x10;
pub const ATOMIC: u32 = 0x14;
pub const RASTER: u32 = 0x15;
pub const DICTIONARY: u32 = 0x16;
pub const GEOMETRIES: u32 = 0x1A;
pub const RIGHTS: u32 = 0x1F;
pub const SKIN: u32 = 0x116;
pub const BONES: u32 = 0x11E;
pub const SPLITS: u32 = 0x50E;
pub const NATIVE: u32 = 0x510;
pub const NAME: u32 = 0x0253_F2FE;

/// A piece of a RenderWare file. Its kind, size and version are the 12 bytes before `at`.
#[derive(Clone, Copy, Debug)]
pub struct Piece {
    pub kind: u32,
    pub at: usize,
    pub size: usize,
}

impl Piece {
    pub fn whole(d: &[u8]) -> Self {
        Self {
            kind: 0,
            at: 0,
            size: d.len(),
        }
    }

    pub fn end(&self) -> usize {
        self.at + self.size
    }

    /// Where its size is written.
    pub fn size_at(&self) -> usize {
        self.at - 8
    }

    pub fn pieces(self, d: &[u8]) -> impl Iterator<Item = Piece> {
        let (mut at, end) = (self.at, self.end().min(d.len()));
        std::iter::from_fn(move || {
            let size = (at + 12 <= end).then(|| word(d, at + 4) as usize)?;
            let own = Piece {
                kind: word(d, at),
                at: at + 12,
                size,
            };
            at = own.end();
            (at <= end).then_some(own)
        })
    }

    pub fn of(self, d: &[u8], kind: u32) -> impl Iterator<Item = Piece> {
        self.pieces(d).filter(move |p| p.kind == kind)
    }

    pub fn find(self, d: &[u8], kind: u32) -> Option<Piece> {
        self.of(d, kind).next()
    }
}

// -- archives

pub const SECTOR: usize = 2048;

pub struct Entry {
    pub name: String,
    pub at: usize,
    pub len: usize,
}

/// An `.IMG`: a directory of 32 bytes for each file, and the files at whole sectors.
pub struct Img {
    /// Its file's name.
    pub name: String,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    size: u64,
    head: Vec<u8>,
    named: HashMap<String, usize>,
}

/// What is written over parts of an archive, and how long it is then.
pub type Parts = (u64, Vec<(u64, Vec<u8>)>);

impl Img {
    pub fn is_one(start: &[u8]) -> bool {
        start.starts_with(b"VER2")
    }

    pub fn open(path: &Path) -> Res<Self> {
        let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
        let bad = || format!("{} is not an archive of San Andreas.", path.display());
        let size = store::size(path).map_err(fail)?;
        let start = store::read_part(path, 0, 8).map_err(fail)?;
        let count = word(&start, 4) as usize;
        if !Self::is_one(&start) || (count * 32 + 8) as u64 > size {
            return Err(bad());
        }
        let head = store::read_part(path, 0, 8 + count * 32).map_err(fail)?;
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let at = 8 + i * 32;
            // How much is read at once, and how much there is, when that is another number.
            let sectors = match half(&head, at + 6) {
                0 => half(&head, at + 4),
                n => n,
            };
            let e = Entry {
                name: text(&head, at + 8, 24),
                at: word(&head, at) as usize * SECTOR,
                len: sectors as usize * SECTOR,
            };
            if (e.at + e.len) as u64 > size || e.len > 0 && e.at < head.len() {
                return Err(bad());
            }
            entries.push(e);
        }
        let mut named = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            named.entry(e.name.to_lowercase()).or_insert(i);
        }
        Ok(Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_uppercase(),
            path: path.to_owned(),
            entries,
            size,
            head,
            named,
        })
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.named
            .get(&name.to_lowercase())
            .map(|i| &self.entries[*i])
    }

    pub fn read(&self, e: &Entry) -> Res<Vec<u8>> {
        let d = store::read_part(&self.path, e.at as u64, e.len);
        d.map_err(|e| format!("{} cannot be read: {e}", self.path.display()))
    }

    /// Whether another archive has the same files at the same places.
    pub fn is_like(&self, other: &Img) -> bool {
        self.size == other.size && self.head == other.head
    }

    /// What to write to put other bytes into some of its files. One that no longer fits where it was goes to the end.
    pub fn parts(&self, changes: &[(&str, &[u8])]) -> Res<Parts> {
        let mut out = Vec::new();
        let mut size = self.size;
        for (name, data) in changes {
            let i = self.named.get(&name.to_lowercase());
            let i = *i.ok_or_else(|| format!("{name} is not in {}.", self.name))?;
            let e = &self.entries[i];
            let len = data.len().next_multiple_of(SECTOR);
            let sectors = u16::try_from(len / SECTOR);
            let sectors = sectors.map_err(|_| format!("{name} is too large for {}.", self.name))?;
            let shares =
                |(k, o): (usize, &Entry)| k != i && o.at < e.at + len && e.at < o.at + o.len;
            let moves = len > e.len || self.entries.iter().enumerate().any(shares);
            let at = if moves {
                size.next_multiple_of(SECTOR as u64)
            } else {
                e.at as u64
            };
            size = size.max(at + len as u64);
            let mut data = data.to_vec();
            data.resize(len, 0);
            out.push((at, data));
            if len != e.len || moves {
                let mut record = self.head[8 + i * 32..][..8].to_vec();
                let (read, kept) = (half(&record, 4), half(&record, 6));
                if len != e.len && read != 0 && kept != 0 && read != kept {
                    return Err(format!(
                        "{name} is read in parts, and has to keep its size in {}.",
                        self.name
                    ));
                }
                let first = u32::try_from(at / SECTOR as u64);
                put_u32(
                    &mut record,
                    0,
                    first.map_err(|_| "The archive is too large.")?,
                );
                for (k, had) in [(4, read != 0 || kept == 0), (6, kept != 0)] {
                    if had {
                        record[k..k + 2].copy_from_slice(&sectors.to_le_bytes());
                    }
                }
                out.push((8 + i as u64 * 32, record));
            }
        }
        Ok((size, out))
    }
}

// -- lists

/// The rows of a list: each with its section, and what is between its commas.
pub fn rows(d: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut section: Option<String> = None;
    for line in latin1_all(d).lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        match &section {
            None => section = Some(line.to_lowercase()),
            Some(_) if line.eq_ignore_ascii_case("end") => section = None,
            Some(s) => {
                let cells = line.split(',').map(|c| c.trim().to_owned());
                out.push((s.clone(), cells.collect()));
            }
        }
    }
    out
}

/// The rows of a list whose words have only spaces between them, in small letters.
pub fn words(d: &[u8]) -> Vec<Vec<String>> {
    let all = latin1_all(d).to_lowercase();
    let of = |line: &str| -> Vec<String> {
        let line = line.split('#').next().unwrap_or_default();
        line.split_whitespace().map(str::to_owned).collect()
    };
    all.lines().map(of).filter(|w| !w.is_empty()).collect()
}
