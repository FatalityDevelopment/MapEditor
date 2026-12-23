//! ZDB archives: a mission's package. Type 1 (SOCOM 3, Combined Assault, Fireteam Bravo 2) and type 2 (SOCOM II), and
//! the memory card pack (.CDB), type 2's table with a longer header.
//!
//! An archive whose files kept their sizes is written with its original layout, the bytes between the files included
//! (they often are not zero); otherwise it is laid out anew.

use std::sync::Arc;

use crate::{
    Res,
    bytes::{self, align, put, put_u32, slice, u32},
};

use super::save::memory_card_pack;

const DEP: u32 = u32::from_le_bytes(*b"DEP_");
const SECTOR: usize = 0x800;
const NAME: usize = 0x40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Type1,
    Type2,
    MemoryCardPack,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// As stored, with backslashes.
    pub path: String,
    data: Arc<[u8]>,
    /// Type 1: the resource's tag (`ISLE`, `ASST`, `DEP_`), its format version, and the data's checksum.
    pub tag: u32,
    pub version: u32,
    checksum: u32,
    /// A `DEP_` descriptor's size word, when it describes no data.
    dependency_size: Option<u32>,
    /// Type 2: the name field as stored (there is rubbish after the zero), and the word after the sizes.
    raw_name: Option<[u8; NAME]>,
    trailing: u32,
    /// Its place in the file it was read from.
    slot: Option<usize>,
}

impl Entry {
    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    /// The file's name without its folder.
    pub fn name(&self) -> &str {
        self.path.rsplit(['\\', '/']).next().unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
struct Slot {
    header: usize,
    offset: usize,
    len: usize,
}

#[derive(Clone, Debug)]
pub struct Archive {
    pub kind: Kind,
    /// The main header as read; sizes and counts in it are written anew.
    head: Vec<u8>,
    pub entries: Vec<Entry>,
    slots: Vec<Slot>,
    gaps: Vec<(usize, Vec<u8>)>,
    original_len: usize,
}

/// CRC-32, and 0 for no data.
pub fn checksum(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !data.iter().fold(!0u32, |c, b| {
        TABLE[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

/// How paths are compared: in any case, either slash, without the `z:` of the disc.
fn comparable(path: &str) -> String {
    let p = path.replace('\\', "/").to_lowercase();
    let p = p.strip_prefix("z:").unwrap_or(&p);
    p.split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn is_archive_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.ends_with(".zdb") || n.ends_with(".cdb")
}

fn padded(text: &str) -> [u8; NAME] {
    let mut out = [0; NAME];
    for (o, b) in out.iter_mut().zip(bytes::to_latin1(text)) {
        *o = b;
    }
    out
}

impl Archive {
    pub fn parse(data: &[u8]) -> Res<Self> {
        let mut a = match u32(data, 0).map_err(|_| "Too short for a ZDB archive.")? {
            0xC8 => Self::parse_type1(data)?,
            0xFC => Self::parse_type2(data, Kind::Type2)?,
            0x110 => return Self::parse_type2(data, Kind::MemoryCardPack),
            magic => {
                return Err(format!(
                    "This is not a ZDB archive: it starts with 0x{magic:08X}."
                ));
            }
        };
        a.keep_gaps(data);
        Ok(a)
    }

    fn new(kind: Kind, head: Vec<u8>) -> Self {
        Self {
            kind,
            head,
            entries: Vec::new(),
            slots: Vec::new(),
            gaps: Vec::new(),
            original_len: 0,
        }
    }

    /// An empty archive of type 2 (SOCOM II).
    pub fn new_type2() -> Self {
        let mut head = vec![0; 0x98];
        for (at, v) in [(0, 0xFC), (4, 1), (8, 0x1234_5678), (0xC, 2)] {
            put_u32(&mut head, at, v);
        }
        Self::new(Kind::Type2, head)
    }

    /// An empty archive of type 1 (SOCOM 3 and later).
    pub fn new_type1(version: u32) -> Self {
        let mut head = vec![0; 0xC4];
        for (at, v) in [(0, 0xC8), (4, 0x58), (8, version)] {
            put_u32(&mut head, at, v);
        }
        Self::new(Kind::Type1, head)
    }

    /// Adds a resource at the end of an archive of type 1.
    pub fn add_resource(&mut self, name: &str, data: Vec<u8>, tag: u32, version: u32) {
        self.entries.push(Entry {
            path: name.to_owned(),
            checksum: checksum(&data),
            data: data.into(),
            tag,
            version,
            dependency_size: None,
            raw_name: None,
            trailing: 0,
            slot: None,
        });
    }

    /// Version 7 has a word more at 0x0C, before the sizes.
    fn shift(&self) -> usize {
        if u32(&self.head, 8).is_ok_and(|v| v >= 7) {
            4
        } else {
            0
        }
    }

    fn parse_type1(data: &[u8]) -> Res<Self> {
        let mut a = Self::new(Kind::Type1, slice(data, 0, 0xC4)?.to_vec());
        let body = u32(data, 0x0C + a.shift())? as usize;
        let step = u32(data, 4)? as usize;
        if step < 0x54 {
            return Err(format!("Its file headers are {step} bytes, too short."));
        }
        let mut at = 0xC8;
        for i in 0..u32(data, 0xC4)? as usize {
            let tag = u32(data, at + 0x40)?;
            let offset = u32(data, at + 0x48)? as usize + body;
            let size = u32(data, at + 0x4C)?;
            // A dependency's size word is an index, and may be -1: such a one has no data of its own.
            let dangling = tag == DEP && offset + size as usize > data.len();
            let len = if dangling { 0 } else { size as usize };
            let offset = if dangling { 0 } else { offset };
            a.entries.push(Entry {
                path: bytes::latin1(slice(data, at, NAME)?),
                data: slice(data, offset, len)?.into(),
                tag,
                version: u32(data, at + 0x44)?,
                checksum: u32(data, at + 0x50)?,
                dependency_size: dangling.then_some(size),
                raw_name: None,
                trailing: 0,
                slot: Some(i),
            });
            a.slots.push(Slot {
                header: at,
                offset,
                len,
            });
            at += step;
        }
        Ok(a)
    }

    fn parse_type2(data: &[u8], kind: Kind) -> Res<Self> {
        let mut a = Self::new(kind, slice(data, 0, 0x98)?.to_vec());
        let mut at = 0xA0;
        for i in 0..u32(data, 0x98)? as usize {
            let step = u32(data, at)? as usize;
            if step < 0x5C {
                return Err(format!("File header {i} is {step} bytes, too short."));
            }
            let raw: [u8; NAME] = slice(data, at + 4, NAME)?.try_into().unwrap();
            let offset = u32(data, at + 0x44)? as usize;
            let len = u32(data, at + 0x48)? as usize;
            a.entries.push(Entry {
                path: bytes::latin1(&raw),
                data: slice(data, offset, len)?.into(),
                tag: 0,
                version: 0,
                checksum: 0,
                dependency_size: None,
                raw_name: Some(raw),
                trailing: u32(data, at + 0x58)?,
                slot: Some(i),
            });
            a.slots.push(Slot {
                header: at,
                offset,
                len,
            });
            at += step;
        }
        Ok(a)
    }

    /// Whether the entry's data is written: a dependency shares its offset with the first real file.
    fn is_payload(&self, e: &Entry) -> bool {
        self.kind != Kind::Type1 || e.tag != DEP
    }

    fn keep_gaps(&mut self, data: &[u8]) {
        let mut used: Vec<(usize, usize)> = self
            .slots
            .iter()
            .zip(&self.entries)
            .filter(|(s, e)| self.is_payload(e) && s.len > 0)
            .map(|(s, _)| (s.offset, s.len))
            .collect();
        used.sort();
        let mut end = 0;
        for (offset, len) in used {
            if offset > end {
                self.gaps.push((end, data[end..offset].to_vec()));
            }
            end = end.max(offset + len);
        }
        if end < data.len() {
            self.gaps.push((end, data[end..].to_vec()));
        }
        self.original_len = data.len();
    }

    pub fn position(&self, path: &str) -> Option<usize> {
        let path = comparable(path);
        self.entries
            .iter()
            .position(|e| comparable(&e.path) == path)
    }

    pub fn find(&self, path: &str) -> Option<&Entry> {
        self.position(path).map(|i| &self.entries[i])
    }

    /// Adds a file at the end.
    pub fn add(&mut self, path: &str, data: impl Into<Arc<[u8]>>) {
        let data = data.into();
        let path = path.strip_prefix("z:").unwrap_or(path);
        self.entries.push(Entry {
            path: path
                .split(['/', '\\'])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\\"),
            checksum: if self.kind == Kind::Type1 {
                checksum(&data)
            } else {
                0
            },
            data,
            tag: 0,
            version: 0,
            dependency_size: None,
            raw_name: None,
            trailing: 0,
            slot: None,
        });
    }

    pub fn replace(&mut self, index: usize, data: Arc<[u8]>) -> Res<()> {
        let type1 = self.kind == Kind::Type1;
        let e = self
            .entries
            .get_mut(index)
            .ok_or_else(|| format!("The archive has no file {index}."))?;
        if type1 && e.tag == DEP {
            return Err(format!("{} is a dependency: it has no data.", e.path));
        }
        if type1 {
            e.checksum = checksum(&data);
        }
        e.data = data;
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let as_read = self.original_len > 0
            && self.entries.len() == self.slots.len()
            && self
                .entries
                .iter()
                .zip(&self.slots)
                .enumerate()
                .all(|(i, (e, s))| e.slot == Some(i) && e.data.len() == s.len);
        match self.kind {
            _ if as_read => self.original_layout(),
            Kind::Type1 => self.lay_out_type1(),
            Kind::Type2 => self.lay_out_type2(),
            // The names were read from fields no longer than a pack allows.
            Kind::MemoryCardPack => memory_card_pack(
                self.entries
                    .iter()
                    .map(|e| (&e.path[..e.path.len().min(NAME - 1)], e.data.as_ref())),
            )
            .unwrap_or_default(),
        }
    }

    fn original_layout(&self) -> Vec<u8> {
        let mut out = vec![0; self.original_len];
        for (at, gap) in &self.gaps {
            put(&mut out, *at, gap);
        }
        for (e, s) in self.entries.iter().zip(&self.slots) {
            if !self.is_payload(e) {
                continue;
            }
            put(&mut out, s.offset, &e.data);
            if self.kind == Kind::Type1 {
                put_u32(&mut out, s.header + 0x50, e.checksum);
            }
        }
        out
    }

    fn lay_out_type1(&self) -> Vec<u8> {
        let shift = self.shift();
        let mut header = 0xC8 + self.entries.len() * 0x58;
        if shift != 0 {
            header = align(header, 0x40);
        } else if u32(&self.head, 0x0C).is_ok_and(|v| v % 16 == 0) {
            header = align(header, 16);
        }
        let mut out = vec![0; header];
        if shift != 0 {
            put(&mut out, 0, &self.head);
        } else {
            put(&mut out, 0, &self.head[..0x20]);
        }
        put_u32(&mut out, 4, 0x58);
        put_u32(&mut out, 0x0C + shift, header as u32);
        put_u32(&mut out, 0xC4, self.entries.len() as u32);
        for (i, e) in self.entries.iter().enumerate() {
            let at = 0xC8 + i * 0x58;
            let mut offset = 0;
            if self.is_payload(e) {
                offset = out.len() - header;
                out.extend_from_slice(&e.data);
                out.resize(header + align(out.len() - header, 16), 0);
            }
            put(&mut out, at, &padded(&e.path));
            for (k, v) in [
                e.tag,
                e.version,
                offset as u32,
                e.dependency_size.unwrap_or(e.data.len() as u32),
                e.checksum,
            ]
            .into_iter()
            .enumerate()
            {
                put_u32(&mut out, at + 0x40 + k * 4, v);
            }
        }
        let body = (out.len() - header) as u32;
        put_u32(&mut out, 0x10 + shift, body);
        out
    }

    fn lay_out_type2(&self) -> Vec<u8> {
        let mut out = vec![0; align(0xA0 + self.entries.len() * 0x5C, SECTOR)];
        put(&mut out, 0, &self.head[..0x14]);
        let version: Vec<u8> = self.head[0x14..]
            .iter()
            .copied()
            .take_while(|b| *b != 0)
            .collect();
        put(&mut out, 0x14, &version);
        put_u32(&mut out, 0x98, self.entries.len() as u32);
        put_u32(&mut out, 0x9C, 0x5C);
        for (i, e) in self.entries.iter().enumerate() {
            let at = 0xA0 + i * 0x5C;
            put_u32(&mut out, at, 0x5C);
            put(
                &mut out,
                at + 4,
                &e.raw_name.unwrap_or_else(|| padded(&e.path)),
            );
            let offset = out.len() as u32;
            put_u32(&mut out, at + 0x44, offset);
            put_u32(&mut out, at + 0x48, e.data.len() as u32);
            put_u32(&mut out, at + 0x58, e.trailing);
            out.extend_from_slice(&e.data);
            out.resize(align(out.len(), SECTOR), 0);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn an_edit_of_the_same_size_keeps_every_other_byte() {
        let mut file = fixture::archive();
        // Between the files there is rubbish in real archives.
        let gap = file.iter().rposition(|b| *b != 0).unwrap() + 5;
        file[gap] = 0xEE;
        let mut a = Archive::parse(&file).unwrap();
        assert_eq!(a.to_bytes(), file);

        let at = a.position("run/mp/tst/aimaps.mps").unwrap();
        let mut data = a.entries[at].data().to_vec();
        data[0x108] = b'X';
        a.replace(at, data.into()).unwrap();
        let out = a.to_bytes();
        assert_eq!(out.len(), file.len());
        assert_eq!(out.iter().zip(&file).filter(|(a, b)| a != b).count(), 1);
    }

    #[test]
    fn a_larger_file_moves_the_ones_after_it() {
        let mut a = Archive::parse(&fixture::archive()).unwrap();
        a.replace(0, vec![7; 5000].into()).unwrap();
        a.add("z:/RUN//new.bin", vec![1, 2, 3]);
        let b = Archive::parse(&a.to_bytes()).unwrap();
        assert_eq!(b.entries.len(), a.entries.len());
        for (a, b) in a.entries.iter().zip(&b.entries) {
            assert_eq!((&a.path, a.data()), (&b.path, b.data()));
        }
        assert_eq!(b.find("run\\new.bin").unwrap().name(), "new.bin");
    }

    #[test]
    fn type_1_keeps_checksums_tags_and_dependencies() {
        assert_eq!((checksum(b"123456789"), checksum(b"")), (0xCBF4_3926, 0));
        for version in [6u32, 7] {
            let mut head = vec![0; 0xC4];
            put_u32(&mut head, 0, 0xC8);
            put_u32(&mut head, 4, 0x58);
            put_u32(&mut head, 8, version);
            let mut a = Archive::new(Kind::Type1, head);
            a.add("needs", vec![]);
            a.entries[0].tag = DEP;
            a.entries[0].dependency_size = Some(u32::MAX);
            a.add("m51_asst", vec![5; 33]);
            a.entries[1].tag = u32::from_le_bytes(*b"ASST");
            let file = a.to_bytes();
            let mut b = Archive::parse(&file).unwrap();
            assert_eq!(b.to_bytes(), file);
            assert_eq!(b.entries[1].checksum, checksum(&[5; 33]));
            assert_eq!(b.entries[0].dependency_size, Some(u32::MAX));
            assert!(b.replace(0, vec![1].into()).is_err());
            b.replace(1, vec![6; 40].into()).unwrap();
            let c = Archive::parse(&b.to_bytes()).unwrap();
            assert_eq!(&**c.entries[1].data(), &[6; 40]);
        }
    }

    #[test]
    fn damaged_archives_are_refused() {
        let file = fixture::archive();
        for len in (0..file.len().min(0x900)).chain([file.len() - 0x800]) {
            assert!(Archive::parse(&file[..len]).is_err());
        }
    }
}
