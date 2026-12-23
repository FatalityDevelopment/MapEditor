//! Pictures as the game stores them: pixels between a texture's own header and registers, and palettes.

use crate::{Res, bytes::slice, picture::Picture};

use super::texture::{Form, HEADER, Header, Palette, parse_header};

/// The GS's alpha, where 0x80 is opaque.
fn alpha(v: u8) -> u8 {
    v.div_ceil(2)
}

fn five_bits(c: [u8; 4]) -> [u8; 2] {
    let v = (c[0] >> 3) as u16 | ((c[1] >> 3) as u16) << 5 | ((c[2] >> 3) as u16) << 10;
    (v | if c[3] >= 0x80 { 0x8000 } else { 0 }).to_le_bytes()
}

/// A palette's `buf`.
pub fn palette(p: &Palette, wide: bool) -> Vec<u8> {
    let stored = (0..256).map(|i| p[i & 0xE7 | (i & 0x08) << 1 | (i & 0x10) >> 1]);
    if wide {
        stored
            .flat_map(|c| [c[0], c[1], c[2], alpha(c[3])])
            .collect()
    } else {
        stored.flat_map(five_bits).collect()
    }
}

/// 256 colours for a picture: boxes round its colours, the largest halved until there are enough.
pub fn colors_of(rgba: &[u8]) -> Palette {
    let pixels = rgba.as_chunks::<4>().0;
    // For each box its pixels, the axis it is longest on and how large it is.
    let measure = |b: &[u32]| {
        let (mut low, mut high) = ([255u8; 4], [0u8; 4]);
        for i in b {
            for k in 0..4 {
                let v = pixels[*i as usize][k];
                low[k] = low[k].min(v);
                high[k] = high[k].max(v);
            }
        }
        let long: [u64; 4] = std::array::from_fn(|k| high[k].saturating_sub(low[k]) as u64);
        let axis = (0..4).rev().max_by_key(|k| long[*k]).unwrap_or(0);
        let size: u64 = long.iter().map(|l| l + 1).product();
        (axis, if b.len() < 2 || size == 1 { 0 } else { size })
    };
    let all: Vec<u32> = (0..pixels.len() as u32).collect();
    let mut boxes = vec![(measure(&all), all)];
    while boxes.len() < 256 {
        let Some(i) = (0..boxes.len()).max_by_key(|i| boxes[*i].0.1) else {
            break;
        };
        let ((axis, size), mut b) = boxes.swap_remove(i);
        if size == 0 {
            boxes.push(((axis, size), b));
            break;
        }
        b.sort_by_key(|i| pixels[*i as usize][axis]);
        let rest = b.split_off(b.len() / 2);
        boxes.extend([(measure(&b), b), (measure(&rest), rest)]);
    }
    let mut out = [[0; 4]; 256];
    for (o, (_, b)) in out.iter_mut().zip(&boxes) {
        let mut sum = [0u64; 4];
        for i in b {
            for (s, v) in sum.iter_mut().zip(pixels[*i as usize]) {
                *s += v as u64;
            }
        }
        *o = sum.map(|s| (s / b.len().max(1) as u64) as u8);
    }
    out
}

/// The entry nearest to each pixel's colour.
pub fn indices(rgba: &[u8], p: &Palette) -> Vec<u8> {
    let mut last = ([0; 4], 0);
    let mut known = std::collections::HashMap::new();
    rgba.as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            if *c != last.0 || known.is_empty() {
                let i = *known.entry(*c).or_insert_with(|| {
                    let far = |e: &[u8; 4]| -> i32 {
                        (0..4).map(|k| (e[k] as i32 - c[k] as i32).pow(2)).sum()
                    };
                    (0..256).min_by_key(|i| far(&p[*i])).unwrap_or(0) as u8
                });
                last = (*c, i);
            }
            last.1
        })
        .collect()
}

/// A picture in place of a texture's pixels, made its size. A texture with a palette takes the one given, or gets
/// one of its own, which is returned.
pub fn texture(
    old: &[u8],
    picture: &Picture,
    with: Option<&Palette>,
) -> Res<(Vec<u8>, Option<Palette>)> {
    let h: Header = parse_header(old)?;
    let p = picture.resized(h.width, h.height);
    // The game's first row is the lowest.
    let rows = p.rgba.chunks_exact(h.width * 4).rev();
    let flipped: Vec<u8> = rows.flatten().copied().collect();
    let pixels = flipped.as_chunks::<4>().0;
    let mut own = None;
    let body: Vec<u8> = match h.form {
        Form::Index8 => {
            let palette = with
                .copied()
                .unwrap_or_else(|| *own.insert(colors_of(&p.rgba)));
            indices(&flipped, &palette)
        }
        Form::Rgba16 => pixels.iter().flat_map(|c| five_bits(*c)).collect(),
        Form::Rgba32 => pixels
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], alpha(c[3])])
            .collect(),
        Form::Rgb24 | Form::Index4 => {
            let bits = h.bits();
            return Err(format!(
                "A texture of {bits} bits a pixel cannot be written here."
            ));
        }
    };
    let mut out = slice(old, 0, HEADER)?.to_vec();
    out.extend(body);
    out.extend(&old[h.tail..]);
    Ok((out, own))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture,
        zipper::{
            texture::{decode, parse_palette},
            zed::Zed,
        },
    };

    #[test]
    fn a_picture_comes_back_from_a_texture() {
        let z = Zed::parse(&fixture::textures()).unwrap();
        let old = &z.nodes[1].data;
        let rgba: Vec<u8> = (0..16u8)
            .flat_map(|i| [i * 16, 255 - i * 16, i, 255])
            .collect();
        let picture = Picture::new(4, 4, rgba.clone());
        let (new, own) = texture(old, &picture, None).unwrap();
        assert_eq!(new.len(), old.len());
        let own = parse_palette(&palette(&own.unwrap(), true)).unwrap();
        assert_eq!(decode(&new, Some(&own)).unwrap().rgba, rgba);
        // With a palette there is, the nearest of its colours.
        let mut two = [[0; 4]; 256];
        two[3] = [255, 0, 0, 255];
        let (new, own) = texture(old, &picture, Some(&two)).unwrap();
        assert!(own.is_none());
        assert_eq!(decode(&new, Some(&two)).unwrap().rgba[15 * 4..], two[3]);
    }

    #[test]
    fn many_colours_become_256() {
        let rgba: Vec<u8> = (0..4096u32)
            .flat_map(|i| [(i & 63) as u8 * 4, (i >> 6) as u8 * 4, 0, 255])
            .collect();
        let p = colors_of(&rgba);
        let near = indices(&rgba, &p);
        for (c, i) in rgba.as_chunks::<4>().0.iter().zip(near) {
            assert!((0..3).all(|k| c[k].abs_diff(p[i as usize][k]) < 24));
        }
        let narrow = parse_palette(&palette(&p, false)).unwrap();
        assert!((0..256).all(|i| p[i][0].abs_diff(narrow[i][0]) < 8));
    }
}
