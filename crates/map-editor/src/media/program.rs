//! What can be read from programs and texts: the sections of an ELF and an IOP module's name, and the strings in any
//! bytes.

use std::collections::HashSet;

use crate::bytes::{latin1, u16, u32};

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: String,
    pub kind: String,
    pub address: u32,
    pub size: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub kind: String,
    pub entry: u32,
    pub sections: Vec<Section>,
    /// The name and version of an IOP module.
    pub module: Option<String>,
}

const MODULE: u32 = 0x7000_0080;

pub fn read(d: &[u8]) -> Option<Program> {
    if d.len() < 0x34 || !d.starts_with(b"\x7FELF\x01") {
        return None;
    }
    let long = |at: usize| u32(d, at).ok();
    let kind = match u16(d, 0x10).ok()? {
        2 => "Program".to_owned(),
        0xFF80 => "IOP module".to_owned(),
        1 => "Relocatable".to_owned(),
        k => format!("Kind {k:#x}"),
    };
    let [each, count, names] = [0x2E, 0x30, 0x32].map(|at| u16(d, at).unwrap_or(0) as usize);
    let table = long(0x20)? as usize;
    let place = |i: usize| table + i * each;
    let text = |at: usize| d.get(at..).map(latin1).unwrap_or_default();
    let mut out = Program {
        kind,
        entry: long(0x18)?,
        sections: Vec::new(),
        module: None,
    };
    if table == 0 || each < 40 || place(count) > d.len() {
        return Some(out);
    }
    let strings = match names < count {
        true => long(place(names) + 0x10)? as usize,
        false => return Some(out),
    };
    for i in 0..count {
        let at = place(i);
        let kind = long(at + 4)?;
        let body = long(at + 0x10)? as usize;
        if kind == 0 {
            continue;
        }
        if kind == MODULE
            && let Ok(v) = u16(d, body + 0x18)
        {
            out.module = Some(format!("{} {}.{}", text(body + 0x1A), v >> 8, v & 0xFF));
        }
        out.sections.push(Section {
            name: text(strings + long(at)? as usize),
            kind: match kind {
                1 => "progbits".into(),
                2 => "symtab".into(),
                3 => "strtab".into(),
                8 => "nobits".into(),
                9 => "rel".into(),
                MODULE => "iopmod".into(),
                k => format!("{k:#x}"),
            },
            address: long(at + 0x0C)?,
            size: long(at + 0x14)?,
        });
    }
    Some(out)
}

fn is_printed(b: u8) -> bool {
    (0x20..0x7F).contains(&b)
}

pub fn is_text(d: &[u8]) -> bool {
    let d = &d[..d.len().min(8192)];
    let plain = d
        .iter()
        .filter(|b| is_printed(**b) || b"\r\n\t".contains(b));
    !d.is_empty() && plain.count() * 100 >= d.len() * 97
}

/// The runs of four letters and more, each once.
pub fn strings(d: &[u8], most: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    d.split(|b| !is_printed(*b))
        .filter(|s| s.len() >= 4)
        .map(latin1)
        .filter(|s| seen.insert(s.clone()))
        .take(most)
        .collect()
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use crate::bytes::{put, put_u32};

    /// An IOP module with its three sections.
    pub fn module() -> Vec<u8> {
        let mut d = vec![0; 0x200];
        put(&mut d, 0, b"\x7FELF\x01");
        put(&mut d, 0x10, &0xFF80u16.to_le_bytes());
        put_u32(&mut d, 0x18, 0x100);
        put_u32(&mut d, 0x20, 0x100);
        for (at, v) in [(0x2E, 40u16), (0x30, 4), (0x32, 3)] {
            put(&mut d, at, &v.to_le_bytes());
        }
        put(&mut d, 0x40, b"\0.iopmod\0.text\0.names\0");
        put(&mut d, 0x80 + 0x18, &0x0102u16.to_le_bytes());
        put(&mut d, 0x80 + 0x1A, b"sound_driver\0");
        let all = [
            (1, 0x7000_0080, 0, 0x80, 40),
            (9, 1, 0x1000, 0x34, 8),
            (15, 3, 0, 0x40, 22),
        ];
        for (i, (name, kind, address, at, size)) in all.into_iter().enumerate() {
            let h = 0x100 + (i + 1) * 40;
            for (k, v) in [
                (0, name),
                (4, kind),
                (0x0C, address),
                (0x10, at),
                (0x14, size),
            ] {
                put_u32(&mut d, h + k, v);
            }
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_is_read() {
        let p = read(&sample::module()).unwrap();
        assert_eq!((p.kind.as_str(), p.entry), ("IOP module", 0x100));
        assert_eq!(p.module.as_deref(), Some("sound_driver 1.2"));
        let names: Vec<_> = p
            .sections
            .iter()
            .map(|s| (s.name.as_str(), s.size))
            .collect();
        assert_eq!(names, [(".iopmod", 40), (".text", 8), (".names", 22)]);
        assert!(read(b"\x7FELF").is_none());
        assert!(is_text(b"BOOT2 = cdrom0:\r\n") && !is_text(&[0; 9]) && !is_text(b""));
        assert_eq!(
            strings(b"abc\0abcd\x01abcd\0longer one", 9),
            ["abcd", "longer one"]
        );
    }
}
