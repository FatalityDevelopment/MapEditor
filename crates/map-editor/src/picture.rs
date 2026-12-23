//! Pictures from the user's files, and as PNG.

use std::{io::Cursor, path::Path};

use image::{ExtendedColorType, ImageEncoder, ImageReader, codecs::png::PngEncoder};
use serde_json::Value;

use crate::Res;

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue and alpha, the top row first.
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn new(width: usize, height: usize, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    pub fn decode(data: &[u8]) -> Res<Self> {
        let wrong = |e: &dyn std::fmt::Display| format!("The picture cannot be read: {e}");
        let i = ImageReader::new(Cursor::new(data))
            .with_guessed_format()
            .map_err(|e| wrong(&e))?
            .decode()
            .map_err(|e| wrong(&e))?
            .into_rgba8();
        Ok(Self::new(
            i.width() as usize,
            i.height() as usize,
            i.into_raw(),
        ))
    }

    pub fn open(path: &Path) -> Res<Self> {
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::decode(&data)
    }

    /// The picture an edit is given, as `imagePath` or `pngBase64`.
    pub fn of(op: &Value) -> Res<Self> {
        if let Some(path) = op["imagePath"].as_str() {
            return Self::open(Path::new(path));
        }
        let text = op["pngBase64"]
            .as_str()
            .ok_or("This edit needs a picture: \"imagePath\" or \"pngBase64\".")?;
        Self::decode(&from_base64(text).ok_or("\"pngBase64\" is not base64.")?)
    }

    pub fn to_png(&self) -> Res<Vec<u8>> {
        let mut out = Vec::new();
        PngEncoder::new(&mut out)
            .write_image(
                &self.rgba,
                self.width as u32,
                self.height as u32,
                ExtendedColorType::Rgba8,
            )
            .map_err(|e| format!("The picture cannot be written: {e}"))?;
        Ok(out)
    }

    pub fn resized(&self, width: usize, height: usize) -> Self {
        if (width, height) == (self.width, self.height) {
            return self.clone();
        }
        // The two pixels a new one is between, and how near the second it is.
        let between = |i: usize, to: usize, from: usize| {
            let at = (i as f64 + 0.5) * from as f64 / to as f64 - 0.5;
            let low = at.floor().max(0.) as usize;
            (
                low,
                (low + 1).min(from - 1),
                (at - low as f64).clamp(0., 1.),
            )
        };
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let (y0, y1, wy) = between(y, height, self.height);
            for x in 0..width {
                let (x0, x1, wx) = between(x, width, self.width);
                for c in 0..4 {
                    let at = |x, y| self.rgba[(y * self.width + x) * 4 + c] as f64;
                    let row = |y| at(x0, y) * (1. - wx) + at(x1, y) * wx;
                    let v = row(y0) * (1. - wy) + row(y1) * wy;
                    rgba.push(v.round_ties_even() as u8);
                }
            }
        }
        Self::new(width, height, rgba)
    }
}

fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.rsplit("base64,").next()?;
    let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for b in text.bytes().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_reads_back() {
        let p = Picture::new(2, 1, vec![1, 2, 3, 255, 200, 100, 0, 128]);
        assert_eq!(Picture::decode(&p.to_png().unwrap()).unwrap(), p);
        assert!(Picture::decode(b"no picture").is_err());
        assert_eq!(p.resized(1, 1).rgba, [100, 51, 2, 192]);
        assert_eq!(p.resized(4, 2).rgba[..4], [1, 2, 3, 255]);
    }

    #[test]
    fn base64_is_read() {
        assert_eq!(from_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(from_base64("data:x;base64,aGk").unwrap(), b"hi");
        assert!(from_base64("a*b").is_none());
    }
}
