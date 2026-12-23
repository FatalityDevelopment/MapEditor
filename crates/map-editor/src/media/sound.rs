//! The console's sounds, 4 bits a sample: `.VAG` files with one, and banks with many one after another. A block is 16
//! bytes, a byte of how it is scaled and predicted, one of flags and 28 samples; flag 1 ends a sound.

use crate::{
    Res,
    bytes::{latin1, u32},
};

const BLOCK: usize = 16;
const EACH: usize = 28;
/// What a sound is played at when nothing says how fast it is.
pub const RATE: u32 = 22050;

#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub rate: u32,
    pub channels: u16,
    /// A sample for each channel, again and again.
    pub samples: Vec<i16>,
}

impl Sound {
    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / (self.rate as f32 * self.channels as f32).max(1.)
    }

    /// As a `.WAV` file.
    pub fn to_wav(&self) -> Vec<u8> {
        let size = self.samples.len() as u32 * 2;
        let frame = self.channels * 2;
        let mut out = Vec::with_capacity(44 + size as usize);
        out.extend(b"RIFF");
        out.extend((36 + size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(self.channels.to_le_bytes());
        out.extend(self.rate.to_le_bytes());
        out.extend((self.rate * u32::from(frame)).to_le_bytes());
        out.extend(frame.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        out.extend(self.samples.iter().flat_map(|s| s.to_le_bytes()));
        out
    }

    /// The loudest of each of `count` parts, from 0 to 1, to be drawn.
    pub fn shape(&self, count: usize) -> Vec<f32> {
        let part = |i: usize| i * self.samples.len() / count;
        let loud = |s: &[i16]| s.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        (0..count)
            .map(|i| loud(&self.samples[part(i)..part(i + 1)]) as f32 / 32768.)
            .collect()
    }
}

/// Decodes blocks up to the end of their sound.
fn decode(d: &[u8]) -> Vec<i16> {
    const BY: [(i32, i32); 5] = [(0, 0), (60, 0), (115, -52), (98, -55), (122, -60)];
    let mut out = Vec::with_capacity(d.len() / BLOCK * EACH);
    let (mut last, mut before) = (0, 0);
    for (n, b) in d.as_chunks::<BLOCK>().0.iter().enumerate() {
        if b[1] == 7 {
            break;
        }
        let (a, c) = BY[usize::from(b[0] >> 4).min(4)];
        let shift = match b[0] & 15 {
            s @ 0..=12 => s,
            _ => 9,
        };
        for i in 0..EACH {
            let four = b[2 + i / 2] >> (4 * (i % 2)) & 15;
            let v = ((u16::from(four) << 12) as i16 as i32) >> shift;
            let v = v + ((last * a + before * c + 32) >> 6);
            let v = v.clamp(i16::MIN.into(), i16::MAX.into());
            out.push(v as i16);
            (before, last) = (last, v);
        }
        if b[1] & 1 != 0 && n > 0 {
            break;
        }
    }
    out
}

/// A `.VAG` file's sound and its name.
pub fn vag(d: &[u8]) -> Res<(Sound, String)> {
    if d.len() < 0x30 || !d.starts_with(b"VAGp") {
        return Err("This is not a VAG sound.".into());
    }
    let number = |at| u32(d, at).map(u32::swap_bytes);
    let rate = match number(0x10)? {
        r @ 1001..96000 => r,
        _ => RATE,
    };
    let end = (0x30 + number(0x0C)? as usize).min(d.len());
    let sound = Sound {
        rate,
        channels: 1,
        samples: decode(&d[0x30..end]),
    };
    Ok((sound, latin1(&d[0x20..0x30])))
}

/// Where the sounds of a bank are and how long each is, in bytes. A `.BNK` says where they start, a `.BD` is nothing
/// else.
pub fn bank(d: &[u8]) -> Vec<(usize, usize)> {
    let (start, len) = bank_body(d).unwrap_or((0, d.len()));
    let mut out = Vec::new();
    // Where the sound begins, and whether any of it is heard.
    let mut open: Option<(usize, bool)> = None;
    let mut close = |open: &mut Option<(usize, bool)>, end: usize| {
        if let Some((from, true)) = open.take()
            && end - from >= BLOCK * 2
        {
            out.push((start + from, end - from));
        }
    };
    for (n, b) in d[start..start + len]
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .enumerate()
    {
        let (at, silent) = (n * BLOCK, b.iter().all(|b| *b == 0));
        // An unused block between sounds.
        if b[1] == 7 {
            close(&mut open, at);
            continue;
        }
        if open.is_none() && silent {
            continue;
        }
        open.get_or_insert((at, false)).1 |= !silent;
        if b[1] & 1 != 0 {
            close(&mut open, at + BLOCK);
        }
    }
    close(&mut open, len - len % BLOCK);
    out
}

/// Where a `.BNK` has its sounds, and how much there is.
pub fn bank_body(d: &[u8]) -> Option<(usize, usize)> {
    let at = |at| u32(d, at).ok().map(|v| v as usize);
    let (start, len) = (at(0x10)?, at(0x14)?);
    let fits = start.checked_add(len)? <= d.len() && start > 0 && len > 0;
    (d.get(0x18..0x1C)? == b"SBlk" && fits).then_some((start, len))
}

/// One sound of a bank, which does not say how fast it is.
pub fn of_bank(d: &[u8], (at, len): (usize, usize), rate: u32) -> Sound {
    Sound {
        rate,
        channels: 1,
        samples: decode(&d[at..at + len]),
    }
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    /// Blocks of a sound that swings between two values.
    pub fn blocks(count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for i in 0..count {
            out.extend([0x02, (i + 1 == count) as u8]);
            out.extend([0x97; 14]);
        }
        out
    }

    pub fn vag() -> Vec<u8> {
        let body = blocks(4);
        let mut out = b"VAGp".to_vec();
        out.extend(4u32.to_be_bytes());
        out.extend([0; 4]);
        out.extend((body.len() as u32).to_be_bytes());
        out.extend(8000u32.to_be_bytes());
        out.extend([0; 12]);
        out.extend(b"step\0\0\0\0\0\0\0\0\0\0\0\0");
        out.extend(body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_read() {
        let (s, name) = vag(&sample::vag()).unwrap();
        assert_eq!(
            (s.rate, name.as_str(), s.samples.len()),
            (8000, "step", 4 * EACH)
        );
        // 7 and -7 in the highest of 16 bits, two places down.
        assert_eq!(s.samples[..3], [7168, -7168, 7168]);
        assert_eq!(s.seconds(), 0.014);
        let wav = s.to_wav();
        assert_eq!((wav.len(), &wav[..4]), (44 + 224, &b"RIFF"[..]));
        assert_eq!(s.shape(2), [0.21875; 2]);
        // The prediction adds what came before.
        let mut d = sample::blocks(2);
        d[0] = 0x12;
        assert_eq!(decode(&d)[..2], [7168, -7168 + 6720]);
        assert!(vag(&d).is_err());
    }

    #[test]
    fn a_bank_has_many() {
        let mut body = vec![0; 16];
        body.extend(sample::blocks(3));
        body.extend([[0, 7].as_slice(), &[0; 14]].concat());
        body.extend(sample::blocks(2));
        assert_eq!(bank(&body), [(16, 48), (80, 32)]);
        let mut bnk = vec![0; 0x20];
        bnk[0x10] = 0x20;
        bnk[0x14] = body.len() as u8;
        bnk[0x18..0x1C].copy_from_slice(b"SBlk");
        bnk.extend(&body);
        let all = bank(&bnk);
        assert_eq!(all, [(48, 48), (112, 32)]);
        assert_eq!(of_bank(&bnk, all[1], RATE).samples.len(), 2 * EACH);
    }
}
