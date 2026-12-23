//! ZED and ZAR files: named records in pre-order, each with how many children follow it, over one shared body. Scenes,
//! models, textures and clutter are all kept in this container.

use std::collections::{HashMap, HashSet};

use crate::{
    Res,
    bytes::{align, latin1, put, put_u32, slice, to_latin1, u32},
};

const HEADER: usize = 0x64;
const RECORD: usize = 0x10;
const ALIGNMENT: usize = 0x10;
/// What the tools that made the files left between the records' data.
const PADDING: u8 = 0xAF;

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub name: String,
    pub data: Vec<u8>,
    /// How many of the records after it are its children (their own children not counted).
    pub children: u32,
}

/// A record with what is under it, to put into a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub name: String,
    pub data: Vec<u8>,
    pub children: Vec<Tree>,
}

#[derive(Clone, Debug)]
pub struct Zed {
    pub root_value: u32,
    string_base: u32,
    word10: u32,
    word58: u32,
    word5c: u32,
    word60: u32,
    pub nodes: Vec<Node>,
    /// The string table's order, which writing keeps. Names are one entry in any case.
    names: Vec<String>,
    known: HashSet<String>,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

impl Default for Zed {
    fn default() -> Self {
        Self {
            root_value: 0,
            string_base: 0x1000_0000,
            word10: 0x10,
            word58: 0,
            word5c: 0x0001_0001,
            word60: 0x0002_0002,
            nodes: Vec::new(),
            names: Vec::new(),
            known: HashSet::new(),
        }
    }
}

impl Zed {
    pub fn parse(data: &[u8]) -> Res<Self> {
        if data.len() < HEADER {
            return Err("Too short for a ZED or ZAR file.".into());
        }
        let count = (u32(data, 4)? as usize)
            .checked_sub(1)
            .ok_or("This is not a ZED or ZAR file: it counts no records.")?;
        let strings = slice(data, HEADER, u32(data, 8)? as usize)?;
        let first = HEADER + strings.len() + 0x10;
        let end = first + count * RECORD;
        let records = slice(data, first, count * RECORD)?;
        let word10 = u32(data, 0x10)?;
        let body = match u32(data, 0x54)? as usize {
            // Sound stores record no body size: it starts at their next sector.
            0 => align(end, (word10 as usize).max(ALIGNMENT)),
            size => data
                .len()
                .checked_sub(size)
                .filter(|b| *b >= end)
                .ok_or("Its records and its data overlap.")?,
        };
        let mut z = Self {
            root_value: u32(data, first - 4)?,
            string_base: u32(data, 0x0C)?,
            word10,
            word58: u32(data, 0x58)?,
            word5c: u32(data, 0x5C)?,
            word60: u32(data, 0x60)?,
            ..Self::default()
        };
        for name in strings.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            z.remember(&latin1(name));
        }
        z.nodes.reserve(count);
        for r in records.as_chunks::<RECORD>().0.iter() {
            let name = u32(r, 0)?
                .checked_sub(z.string_base)
                .and_then(|at| strings.get(at as usize..))
                .map(latin1)
                .ok_or("A record's name is outside the string table.")?;
            let size = u32(r, 8)? as usize;
            let payload = if size == 0 {
                &[]
            } else {
                slice(data, body + u32(r, 4)? as usize, size)
                    .map_err(|_| format!("The data of {name} is outside the file."))?
            };
            z.push(&name, payload.to_vec(), u32(r, 12)?);
        }
        Ok(z)
    }

    fn remember(&mut self, name: &str) {
        if self.known.insert(key(name)) {
            self.names.push(name.to_owned());
        }
    }

    /// One with the same settings and no records.
    pub fn empty(&self) -> Self {
        Self {
            string_base: self.string_base,
            word10: self.word10,
            word58: self.word58,
            word5c: self.word5c,
            word60: self.word60,
            ..Self::default()
        }
    }

    /// Adds a record at the end; the caller keeps the counts right.
    pub fn push(&mut self, name: &str, data: Vec<u8>, children: u32) {
        self.insert(self.nodes.len(), name, data, children);
    }

    pub fn rename(&mut self, index: usize, name: &str) {
        self.remember(name);
        name.clone_into(&mut self.nodes[index].name);
    }

    /// The first record with this name, in any case.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|n| n.name.eq_ignore_ascii_case(name))
    }

    /// Adds a record with all under it beside the outermost ones.
    pub fn add(&mut self, tree: &Tree) -> usize {
        let at = self.nodes.len();
        self.put(at, tree);
        self.root_value += 1;
        at
    }

    /// Takes an outermost record out, or any other.
    pub fn cut(&mut self, index: usize) {
        if self.parents()[index].is_none() {
            self.root_value = self.root_value.saturating_sub(1);
        }
        self.remove(index);
    }

    fn insert(&mut self, at: usize, name: &str, data: Vec<u8>, children: u32) {
        self.remember(name);
        self.nodes.insert(
            at,
            Node {
                name: name.to_owned(),
                data,
                children,
            },
        );
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let used: HashSet<String> = self.nodes.iter().map(|n| key(&n.name)).collect();
        let (mut strings, mut offsets) = (Vec::new(), HashMap::new());
        for name in self.names.iter().filter(|n| used.contains(&key(n))) {
            offsets.insert(key(name), strings.len() as u32);
            strings.extend(to_latin1(name));
            strings.push(0);
        }
        let first = HEADER + strings.len() + 0x10;
        let end = first + self.nodes.len() * RECORD;
        let mut out = vec![0; end];
        out.resize(align(end, ALIGNMENT), PADDING);
        let body = out.len();
        for (i, n) in self.nodes.iter().enumerate() {
            let at = first + i * RECORD;
            put_u32(&mut out, at, self.string_base + offsets[&key(&n.name)]);
            put_u32(&mut out, at + 8, n.data.len() as u32);
            put_u32(&mut out, at + 12, n.children);
            if !n.data.is_empty() {
                let offset = (out.len() - body) as u32;
                put_u32(&mut out, at + 4, offset);
                out.extend_from_slice(&n.data);
                out.resize(align(out.len(), ALIGNMENT), PADDING);
            }
        }
        let or = |v: u32, default: u32| if v == 0 { default } else { v };
        let size = (out.len() - body) as u32;
        for (at, v) in [
            (0x04, self.nodes.len() as u32 + 1),
            (0x08, strings.len() as u32),
            (0x0C, self.string_base),
            (0x10, or(self.word10, 0x10)),
            (0x54, size),
            (0x58, self.word58),
            (0x5C, self.word5c),
            (0x60, or(self.word60, 0x0002_0002)),
            (first - 4, self.root_value),
        ] {
            put_u32(&mut out, at, v);
        }
        put(&mut out, HEADER, &strings);
        out
    }

    // -- the tree

    /// One past the last record under `index`.
    pub fn end(&self, index: usize) -> usize {
        let (mut at, mut left) = (index, 1u64);
        while left > 0 && at < self.nodes.len() {
            left = left - 1 + self.nodes[at].children as u64;
            at += 1;
        }
        at
    }

    /// Each record's parent.
    pub fn parents(&self) -> Vec<Option<usize>> {
        let mut open: Vec<(usize, u32)> = Vec::new();
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                while open.last().is_some_and(|(_, left)| *left == 0) {
                    open.pop();
                }
                let parent = open.last_mut().map(|(p, left)| {
                    *left -= 1;
                    *p
                });
                open.push((i, n.children));
                parent
            })
            .collect()
    }

    pub fn children(&self, index: usize) -> Vec<usize> {
        let (mut out, mut at) = (Vec::new(), index + 1);
        while (out.len() as u32) < self.nodes[index].children && at < self.nodes.len() {
            out.push(at);
            at = self.end(at);
        }
        out
    }

    pub fn child(&self, index: usize, name: &str) -> Option<usize> {
        self.children(index)
            .into_iter()
            .find(|c| self.nodes[*c].name == name)
    }

    pub fn copy(&self, index: usize) -> Tree {
        Tree {
            name: self.nodes[index].name.clone(),
            data: self.nodes[index].data.clone(),
            children: self
                .children(index)
                .into_iter()
                .map(|c| self.copy(c))
                .collect(),
        }
    }

    /// Takes the record out with what is under it.
    pub fn remove(&mut self, index: usize) {
        let parent = self.parents()[index];
        self.nodes.drain(index..self.end(index));
        if let Some(p) = parent {
            self.nodes[p].children -= 1;
        }
    }

    /// One past the last record it put in.
    fn put(&mut self, at: usize, t: &Tree) -> usize {
        self.insert(at, &t.name, t.data.clone(), t.children.len() as u32);
        t.children.iter().fold(at + 1, |at, c| self.put(at, c))
    }

    /// Puts `tree` in as the last child of `parent`; where it is now.
    pub fn append(&mut self, parent: usize, tree: &Tree) -> usize {
        let start = self.end(parent);
        self.put(start, tree);
        self.nodes[parent].children += 1;
        start
    }
}

/// Whether the bytes, of which the first are enough, start as one of these files does.
pub fn is_zed(d: &[u8]) -> bool {
    let z = |at| u32(d, at).unwrap_or(0);
    d.len() >= HEADER
        && z(0x0C) == 0x1000_0000
        && (1..=4_000_000).contains(&z(4))
        && matches!(z(0x10), 1..=0x10000)
}

/// A record in the table of a file that is not read whole.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: String,
    /// Where its data is in the file.
    pub at: u64,
    pub size: u64,
}

/// The records of a file with `len` bytes, of which `read` answers parts: where one starts and how long it is.
pub fn records(len: u64, read: impl Fn(u64, usize) -> Res<Vec<u8>>) -> Res<Vec<Record>> {
    let head = read(0, HEADER)?;
    if !is_zed(&head) {
        return Err("This is not a ZED or ZAR file.".into());
    }
    let z = |at| u32(&head, at).map(|v| v as usize);
    let (count, strings) = (z(4)? - 1, z(8)?);
    let table = strings + 0x10 + count * RECORD;
    if (HEADER + table) as u64 > len {
        return Err("Its records are cut off.".into());
    }
    let d = read(HEADER as u64, table)?;
    let end = HEADER + table;
    let body = match z(0x54)? as u64 {
        0 => align(end, z(0x10)?.max(ALIGNMENT)) as u64,
        size => len.checked_sub(size).ok_or("Its body is too large.")?,
    };
    let (names, all) = d.split_at_checked(strings).ok_or("It is cut off.")?;
    let all = slice(all, 0x10, count * RECORD)?.as_chunks::<RECORD>().0;
    all.iter()
        .map(|r| {
            let name = u32(r, 0)?.wrapping_sub(u32(&head, 0x0C)?) as usize;
            let name = names.get(name..).map(latin1);
            Ok(Record {
                name: name.ok_or("A record's name is outside the string table.")?,
                at: body + u64::from(u32(r, 4)?),
                size: u64::from(u32(r, 8)?),
            })
        })
        .collect()
}

/// Changes one record's data in a file and leaves every other byte as it was. Data that needs more room moves what
/// comes after it by whole alignment units.
pub fn splice(file: &[u8], index: usize, data: &[u8]) -> Res<Vec<u8>> {
    let z = |at| u32(file, at).map(|v| v as usize);
    let count = z(4)?.checked_sub(1).ok_or("It counts no records.")?;
    if index >= count {
        return Err(format!("There is no record {index}."));
    }
    let first = HEADER + z(8)? + 0x10;
    let end = first + count * RECORD;
    slice(file, first, count * RECORD)?;
    let unit = z(0x10)?.max(ALIGNMENT);
    let body_size = z(0x54)?;
    let body = match body_size {
        0 => align(end, unit),
        n => file.len().checked_sub(n).ok_or("Its body is too large.")?,
    };
    let body_len = file.len().saturating_sub(body);
    let record = first + index * RECORD;
    let empty = z(record + 8)? == 0;
    if empty && data.is_empty() {
        return Ok(file.to_vec());
    }
    let offset = if empty {
        align(body_len, 16)
    } else {
        z(record + 4)?
    };
    if offset > align(body_len, 16) {
        return Err(format!("The data of record {index} is outside the file."));
    }
    // Its room: up to the next record's data, or the end.
    let mut next = body_len.max(offset);
    for i in 0..count {
        let (o, size) = (z(first + i * RECORD + 4)?, z(first + i * RECORD + 8)?);
        if size > 0 && o > offset {
            next = next.min(o);
        }
    }
    let grow = align(data.len().saturating_sub(next - offset), unit);
    let mut out = file[..(body + next).min(file.len())].to_vec();
    out.resize(body + next + grow, 0);
    put(&mut out, body + offset, data);
    out.extend_from_slice(file.get(body + next..).unwrap_or_default());
    put_u32(&mut out, record + 4, offset as u32);
    put_u32(&mut out, record + 8, data.len() as u32);
    if grow > 0 {
        for i in (0..count).filter(|i| *i != index) {
            let at = first + i * RECORD + 4;
            let o = z(at)?;
            if z(at + 4)? > 0 && o > offset {
                put_u32(&mut out, at, (o + grow) as u32);
            }
        }
    }
    if body_size != 0 {
        let size = (out.len() - body) as u32;
        put_u32(&mut out, 0x54, size);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Zed {
        let mut z = Zed::default();
        z.push("root", vec![], 2);
        z.push("a", vec![1, 2, 3], 1);
        z.push("leaf", vec![9; 20], 0);
        z.push("b", vec![4], 0);
        z.root_value = 1;
        z
    }

    #[test]
    fn keeps_records_and_their_tree() {
        let z = Zed::parse(&sample().to_bytes()).unwrap();
        assert_eq!(z.nodes, sample().nodes);
        assert_eq!(z.parents(), [None, Some(0), Some(1), Some(0)]);
        assert_eq!((z.children(0), z.end(1)), (vec![1, 3], 3));
        assert_eq!(z.to_bytes(), sample().to_bytes());
    }

    #[test]
    fn removes_and_adds_with_what_is_under_it() {
        let mut z = sample();
        let a = z.copy(1);
        z.remove(1);
        assert_eq!(z.nodes.len(), 2);
        assert_eq!(z.append(0, &a), 2);
        assert_eq!(z.children(0), [1, 2]);
        assert_eq!(z.copy(2), a);
    }

    #[test]
    fn splicing_changes_one_record_only() {
        let file = sample().to_bytes();
        for data in [vec![7; 2], vec![7; 16], vec![7; 50]] {
            let z = Zed::parse(&splice(&file, 1, &data).unwrap()).unwrap();
            assert_eq!(z.nodes[1].data, data);
            assert_eq!(z.nodes[2..], sample().nodes[2..]);
        }
        let z = Zed::parse(&splice(&file, 0, &[5; 5]).unwrap()).unwrap();
        assert_eq!(z.nodes[0].data, [5; 5]);
        assert_eq!(z.nodes[1..], sample().nodes[1..]);
    }

    #[test]
    fn damaged_files_are_refused() {
        let file = sample().to_bytes();
        for len in 0..file.len() {
            let _ = Zed::parse(&file[..len]);
        }
        for at in (4..file.len() - 4).step_by(4) {
            let mut bad = file.clone();
            put_u32(&mut bad, at, 0x7FFF_FFFF);
            let _ = Zed::parse(&bad).map(|z| z.parents());
            let _ = splice(&bad, 1, &[0; 40]);
        }
    }
}
