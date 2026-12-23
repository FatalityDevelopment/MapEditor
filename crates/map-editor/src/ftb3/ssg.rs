//! Fireteam Bravo 3's `.ssg` files: a header, a table of what is in them, the names and one block of data, which can
//! be packed.
//!
//! The header: a version (6), 1 when the data is packed, the table's size, the names' size, the data's size and at
//! 0x18 its size packed. In the table a record has where its name is, its size, where its data is and its kind.

use std::path::Path;

use crate::{
    Res,
    bytes::{f32, latin1, put_u32, u32},
    store,
};

const HEADER: usize = 0x20;
const VERSION: u32 = 6;
/// More than the console's memory, so what says it is larger is damaged.
const MOST: usize = 128 << 20;

pub const PIECE: u8 = 0x00;
pub const TEXTURE: u8 = 0x01;
pub const INSTANCE: u8 = 0x07;
pub const MODEL: u8 = 0x0B;
/// Something with a place: a door, a turret, or where a side starts.
pub const PLACE: u8 = 0x14;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub kind: u8,
    pub size: usize,
    /// In the data.
    pub at: usize,
}

pub struct Ssg {
    head: Vec<u8>,
    packed: bool,
    pub entries: Vec<Entry>,
    pub data: Vec<u8>,
}

/// The sizes of the table and of the names, when `d` starts like such a file.
fn sizes(d: &[u8], len: u64) -> Option<(usize, usize)> {
    let word = |at: usize| u32(d, at).ok();
    let (table, names) = (word(8)? as usize, word(12)? as usize);
    let fits = (HEADER + table + names) as u64 <= len;
    let known = word(0)? == VERSION && word(4)? <= 1 && table.is_multiple_of(16);
    (known && fits && d.len() >= HEADER).then_some((table, names))
}

/// What is in a file, by its start alone.
fn entries(head: &[u8], table: usize) -> Vec<Entry> {
    let names = &head[HEADER + table..];
    let records = head[HEADER..HEADER + table].as_chunks::<16>().0.iter();
    let of = |r: &[u8; 16]| {
        let word = |at: usize| u32(r, at).unwrap_or(0) as usize;
        Entry {
            name: latin1(names.get(word(0)..).unwrap_or_default()),
            kind: r[12],
            size: word(4),
            at: word(8),
        }
    };
    records.map(of).collect()
}

pub fn is_ssg(path: &Path) -> bool {
    let Ok(len) = store::size(path) else {
        return false;
    };
    store::read_part(path, 0, HEADER).is_ok_and(|d| sizes(&d, len).is_some())
}

/// What a file says is in it, without its data.
pub fn list(path: &Path) -> Res<Vec<Entry>> {
    let fail = |e: std::io::Error| format!("{} cannot be read: {e}", path.display());
    let len = store::size(path).map_err(fail)?;
    let start = store::read_part(path, 0, HEADER).map_err(fail)?;
    let (table, names) = sizes(&start, len).ok_or_else(|| not_one(path))?;
    let head = store::read_part(path, 0, HEADER + table + names).map_err(fail)?;
    if head.len() < HEADER + table + names {
        return Err(not_one(path));
    }
    Ok(entries(&head, table))
}

fn not_one(path: &Path) -> String {
    format!("{} is not an .ssg file.", path.display())
}

impl Ssg {
    pub fn open(path: &Path) -> Res<Self> {
        let d = store::read(path).map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        Self::parse(&d).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn parse(d: &[u8]) -> Res<Self> {
        let (table, names) = sizes(d, d.len() as u64).ok_or("It is not an .ssg file.")?;
        let (head, body) = d.split_at(HEADER + table + names);
        let packed = u32(d, 4)? == 1;
        let data = if packed {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, MOST)
                .map_err(|e| format!("Its data cannot be unpacked: {e}"))?
        } else {
            body.to_vec()
        };
        let mut entries = entries(head, table);
        entries.retain(|e| {
            e.at.checked_add(e.size)
                .is_some_and(|end| end <= data.len())
        });
        Ok(Self {
            head: head.to_vec(),
            packed,
            entries,
            data,
        })
    }

    /// The file with the data as it is now. One that is packed is packed again.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.head.clone();
        put_u32(&mut out, 0x10, self.data.len() as u32);
        if self.packed {
            let body = miniz_oxide::deflate::compress_to_vec_zlib(&self.data, 9);
            put_u32(&mut out, 0x18, body.len() as u32);
            out.extend(body);
        } else {
            out.extend(&self.data);
        }
        out
    }

    pub fn of(&self, kind: u8) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.kind == kind)
    }

    pub fn u32(&self, at: usize) -> u32 {
        u32(&self.data, at).unwrap_or(0)
    }

    pub fn f32(&self, at: usize) -> f32 {
        f32(&self.data, at).unwrap_or(0.)
    }

    /// 16 finite numbers.
    pub fn matrix(&self, at: usize) -> Option<crate::matrix::Matrix> {
        let m = std::array::from_fn(|i| self.f32(at + 4 * i));
        (at + 64 <= self.data.len() && m.iter().all(|v| v.is_finite())).then_some(m)
    }

    /// The text at a place, which ends before `end` at the latest.
    pub fn text(&self, at: usize, end: usize) -> String {
        latin1(self.data.get(at..end).unwrap_or_default())
    }
}
