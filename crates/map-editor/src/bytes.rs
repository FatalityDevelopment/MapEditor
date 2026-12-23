//! Little-endian reads that say when they run past the end, and writes into a buffer.

use crate::Res;

pub fn slice(d: &[u8], at: usize, len: usize) -> Res<&[u8]> {
    at.checked_add(len)
        .and_then(|end| d.get(at..end))
        .ok_or_else(|| format!("The file ends before 0x{at:X} + {len} bytes."))
}

pub fn u16(d: &[u8], at: usize) -> Res<u16> {
    Ok(u16::from_le_bytes(slice(d, at, 2)?.try_into().unwrap()))
}

pub fn u32(d: &[u8], at: usize) -> Res<u32> {
    Ok(u32::from_le_bytes(slice(d, at, 4)?.try_into().unwrap()))
}

pub fn f32(d: &[u8], at: usize) -> Res<f32> {
    Ok(f32::from_bits(u32(d, at)?))
}

/// Overwrites what is at `at`, which the caller has made sure is there.
pub fn put(d: &mut [u8], at: usize, bytes: &[u8]) {
    d[at..at + bytes.len()].copy_from_slice(bytes);
}

pub fn put_u32(d: &mut [u8], at: usize, v: u32) {
    put(d, at, &v.to_le_bytes());
}

pub fn put_f32(d: &mut [u8], at: usize, v: f32) {
    put(d, at, &v.to_le_bytes());
}

pub fn align(v: usize, to: usize) -> usize {
    v.div_ceil(to) * to
}

/// The text up to a zero byte (or the end), one character a byte.
pub fn latin1(d: &[u8]) -> String {
    d.iter()
        .take_while(|b| **b != 0)
        .map(|b| *b as char)
        .collect()
}

/// All the bytes as characters, the zeros too.
pub fn latin1_all(d: &[u8]) -> String {
    d.iter().map(|b| *b as char).collect()
}

/// `text` as bytes, one a character; what does not fit in a byte becomes `?`.
pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
        .collect()
}
