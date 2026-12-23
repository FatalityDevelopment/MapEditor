//! The pieces Battlefront's `.LVL` files are made of: four letters, a size, and as many bytes, up to a multiple of
//! four. A file is one piece, `ucfb`, of pieces; most hold pieces themselves. `lvl_` is a level in a level, whose
//! pieces are after a number and a size.

use crate::bytes::{f32, latin1, u16, u32};

#[derive(Clone, Copy)]
pub struct Piece<'a> {
    data: &'a [u8],
    /// Where it is in the file.
    pub at: usize,
    pub tag: &'a [u8],
    pub body: &'a [u8],
}

pub fn is_level(d: &[u8]) -> bool {
    d.len() >= 8 && d.starts_with(b"ucfb")
}

impl<'a> Piece<'a> {
    /// The piece at a place in a file.
    pub fn at(data: &'a [u8], at: usize) -> Option<Self> {
        let tag = data.get(at..at + 4)?;
        let letter = |c: &u8| c.is_ascii_alphanumeric() || b"_\"&^".contains(c);
        let size = u32(data, at + 4).ok()? as usize;
        let body = data.get(at + 8..(at + 8).checked_add(size)?)?;
        tag.iter().all(letter).then_some(Self {
            data,
            at,
            tag,
            body,
        })
    }

    /// The whole of a file, whose size can say more than there is.
    pub fn root(data: &'a [u8]) -> Option<Self> {
        let size = u32(data, 4).ok()? as usize;
        is_level(data).then(|| Self {
            data,
            at: 0,
            tag: &data[..4],
            body: &data[8..data.len().min(size.saturating_add(8))],
        })
    }

    /// Where its bytes are in the file.
    pub fn start(&self) -> usize {
        self.at + 8
    }

    pub fn children(&self) -> impl Iterator<Item = Piece<'a>> + use<'a> {
        let (data, end) = (self.data, self.start() + self.body.len());
        let mut at = self.start() + if self.tag == b"lvl_" { 8 } else { 0 };
        std::iter::from_fn(move || {
            let p = Piece::at(data, at).filter(|p| p.start() + p.body.len() <= end)?;
            at = (p.start() + p.body.len()).next_multiple_of(4);
            Some(p)
        })
    }

    pub fn all(&self, tag: &'static str) -> impl Iterator<Item = Piece<'a>> + use<'a> {
        self.children().filter(move |c| c.tag == tag.as_bytes())
    }

    pub fn child(&self, tag: &'static str) -> Option<Piece<'a>> {
        self.all(tag).next()
    }

    /// The text from a place in it, up to its end or a zero.
    pub fn text(&self, from: usize) -> String {
        latin1(self.body.get(from..).unwrap_or_default())
    }

    /// The text of a piece in it, when there is some.
    pub fn text_of(&self, tag: &'static str) -> Option<String> {
        self.child(tag).map(|c| c.text(0)).filter(|t| !t.is_empty())
    }

    pub fn u16(&self, at: usize) -> u16 {
        u16(self.body, at).unwrap_or(0)
    }

    pub fn i16(&self, at: usize) -> i16 {
        self.u16(at) as i16
    }

    pub fn u32(&self, at: usize) -> u32 {
        u32(self.body, at).unwrap_or(0)
    }

    pub fn f32(&self, at: usize) -> f32 {
        f32(self.body, at).unwrap_or(0.)
    }

    /// Its texts, one after the other with a zero after each.
    pub fn texts(&self) -> impl Iterator<Item = String> + use<'a> {
        let end = self.body.strip_suffix(&[0]).unwrap_or(self.body);
        end.split(|b| *b == 0).map(latin1)
    }
}

/// Unpacks at most `most` bytes: a byte with its top bit set has the next `unit` bytes that many times and once more,
/// another one that many units and one more as they are.
pub fn unpack(d: &[u8], unit: usize, most: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(most);
    let mut at = 0;
    while let Some(&c) = d.get(at).filter(|_| out.len() < most) {
        at += 1;
        let count = (c as usize & 0x7F) + 1;
        if c & 0x80 != 0 {
            let Some(one) = d.get(at..at + unit) else {
                break;
            };
            (0..count).for_each(|_| out.extend(one));
            at += unit;
        } else {
            let end = (at + count * unit).min(d.len());
            out.extend(&d[at..end]);
            at = end;
        }
    }
    out.resize(most, 0);
    out
}
