//! Screens without a header (`RUN/RAW/*.RAW`, `NETGUI/*.RGB`): 3 or 4 bytes for each point, the top row first. How wide
//! one is is not said, so it is the width with which neighbours differ least: a wrong one tears the rows apart.

use crate::{Res, picture::Picture};

const WIDTHS: [usize; 7] = [640, 512, 480, 448, 320, 256, 128];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub width: usize,
    pub height: usize,
    /// Bytes for each point.
    pub each: usize,
}

fn unrest(d: &[u8], l: Layout) -> f64 {
    let (mut sum, mut count) = (0u64, 0u64);
    let row = l.width * l.each;
    for y in (0..l.height - 1).step_by((l.height / 128).max(1)) {
        for x in (0..l.width - 1).step_by((l.width / 128).max(1)) {
            let i = y * row + x * l.each;
            for k in i..i + 3 {
                sum +=
                    u64::from(d[k].abs_diff(d[k + row])) + u64::from(d[k].abs_diff(d[k + l.each]));
            }
            count += 1;
        }
    }
    sum as f64 / count.max(1) as f64
}

pub fn layout(d: &[u8]) -> Option<Layout> {
    let mut best: Option<(f64, Layout)> = None;
    for each in [4, 3] {
        let points = d.len() / each;
        if !d.len().is_multiple_of(each) {
            continue;
        }
        for width in WIDTHS {
            let height = points / width;
            if !points.is_multiple_of(width) || height < 32 {
                continue;
            }
            let l = Layout {
                width,
                height,
                each,
            };
            // The console's own width, when others are as good: a plain picture is even at any.
            let much = unrest(d, l) * if width == 640 { 0.8 } else { 1. };
            if best.is_none_or(|b| much < b.0) {
                best = Some((much, l));
            }
        }
    }
    best.map(|b| b.1)
}

pub fn read(d: &[u8]) -> Res<(Picture, Layout)> {
    let l = layout(d).ok_or("No size of a screen fits this file.")?;
    let rgba = d
        .chunks_exact(l.each)
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect();
    Ok((Picture::new(l.width, l.height, rgba), l))
}

/// The screen with another picture of its size.
pub fn write(d: &[u8], with: &Picture) -> Res<Vec<u8>> {
    let l = layout(d).ok_or("No size of a screen fits this file.")?;
    if (with.width, with.height) != (l.width, l.height) {
        return Err(format!(
            "The picture has to be {}×{}, and is {}×{}.",
            l.width, l.height, with.width, with.height
        ));
    }
    let mut out = d.to_vec();
    for (to, from) in out
        .chunks_exact_mut(l.each)
        .zip(with.rgba.as_chunks::<4>().0)
    {
        to[..3].copy_from_slice(&from[..3]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_is_found() {
        for (width, height, each) in [(512, 448, 4), (640, 448, 3), (256, 64, 3)] {
            let point = |i: usize| {
                let (x, y) = (i % width, i / width);
                [(x * 200 / width) as u8, (y * 200 / height) as u8, 40, 128][..each].to_vec()
            };
            let d: Vec<u8> = (0..width * height).flat_map(point).collect();
            let (p, l) = read(&d).unwrap();
            assert_eq!((l.width, l.height, l.each), (width, height, each));
            assert_eq!(
                p.rgba[4 * width - 4..4 * width],
                [(199.min(200 * (width - 1) / width)) as u8, 0, 40, 255]
            );
            let mut other = p.clone();
            other.rgba[0] = 9;
            let new = write(&d, &other).unwrap();
            assert_eq!((new[0], &new[1..]), (9, &d[1..]));
            assert!(write(&d, &Picture::new(1, 1, vec![0; 4])).is_err());
        }
        assert!(read(&[0; 100]).is_err());
    }
}
