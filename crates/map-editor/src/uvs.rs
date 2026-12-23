//! Where the triangles of a model are on their texture, as a picture to work on: the texture, repeated, with the
//! edges and corners over it.

use std::collections::BTreeSet;

use crate::{render::Shading, scene::Picture, sculpt::Of, zipper::model::Chunk};

/// What part of the texture is looked at. V goes up.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sheet {
    pub center: [f32; 2],
    /// Pixels to one repeat of the texture.
    pub zoom: f32,
    pub size: [usize; 2],
}

impl Default for Sheet {
    fn default() -> Self {
        Self {
            center: [0.5; 2],
            zoom: 200.,
            size: [1; 2],
        }
    }
}

const BEHIND: [u8; 3] = [0x1E, 0x1E, 0x1E];
const EDGE: [u8; 3] = [0x9A, 0xA8, 0xB8];
const BORDER: [u8; 3] = [0x4D, 0x9C, 0xF0];
const CHOSEN: [u8; 3] = [0xFF, 0xB0, 0x30];

impl Sheet {
    pub fn to_screen(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        [
            self.size[0] as f32 / 2. + (u - self.center[0]) * self.zoom,
            self.size[1] as f32 / 2. - (v - self.center[1]) * self.zoom,
        ]
    }

    pub fn to_uv(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.center[0] + (x - self.size[0] as f32 / 2.) / self.zoom,
            self.center[1] - (y - self.size[1] as f32 / 2.) / self.zoom,
        ]
    }

    /// Nearer or farther, with what is at `at` staying there.
    pub fn zoom_at(&mut self, at: [f32; 2], by: f32) {
        let before = self.to_uv(at);
        self.zoom = (self.zoom * by).clamp(8., 20_000.);
        let after = self.to_uv(at);
        for k in 0..2 {
            self.center[k] += before[k] - after[k];
        }
    }

    /// Shows a part of the texture whole.
    pub fn frame(&mut self, low: [f32; 2], high: [f32; 2]) {
        let wide = [0, 1].map(|k| (high[k] - low[k]).max(0.02));
        self.center = [0, 1].map(|k| (low[k] + high[k]) / 2.);
        let fits = [0, 1].map(|k| self.size[k] as f32 * 0.85 / wide[k]);
        self.zoom = fits[0].min(fits[1]).clamp(8., 20_000.);
    }

    /// The picture, as blue, green, red and alpha.
    pub fn draw(
        &self,
        picture: Option<&Picture>,
        chunks: &[(usize, &Chunk)],
        chosen: &BTreeSet<Of>,
        shading: Shading,
    ) -> Vec<u8> {
        let [w, h] = self.size;
        let mut out = Vec::with_capacity(w * h * 4);
        let first = picture.map(|p| &p.levels[0]);
        for y in 0..h {
            for x in 0..w {
                let [u, v] = self.to_uv([x as f32 + 0.5, y as f32 + 0.5]);
                let mut c = BEHIND;
                if let Some(l) = first.filter(|_| shading != Shading::Wire) {
                    let at = |v: f32, size: usize| {
                        ((v - v.floor()) * size as f32).min(size as f32 - 1.) as usize
                    };
                    let p = l.rgba[at(1. - v, l.height) * l.width + at(u, l.width)];
                    // Its repeats are dimmer.
                    let own = (0. ..1.).contains(&u) && (0. ..1.).contains(&v);
                    let much = p[3] as f32 / 255. * if own { 0.75 } else { 0.35 };
                    c = std::array::from_fn(|k| {
                        (BEHIND[k] as f32 + (p[k] as f32 - BEHIND[k] as f32) * much) as u8
                    });
                }
                out.extend([c[2], c[1], c[0], 255]);
            }
        }
        let corners = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]].map(|p| self.to_screen(p));
        for i in 0..4 {
            self.line(&mut out, corners[i], corners[(i + 1) % 4], BORDER);
        }
        for (i, c) in chunks {
            for t in &c.triangles {
                let p = t.map(|v| self.to_screen(c.uvs[v as usize]));
                let on = t.map(|v| chosen.contains(&(*i, v as usize)));
                for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                    let color = if on[a] && on[b] { CHOSEN } else { EDGE };
                    self.line(&mut out, p[a], p[b], color);
                }
            }
        }
        for (i, c) in chunks {
            for (v, uv) in c.uvs.iter().enumerate() {
                let on = chosen.contains(&(*i, v));
                self.dot(
                    &mut out,
                    self.to_screen(*uv),
                    if on { CHOSEN } else { EDGE },
                    on,
                );
            }
        }
        out
    }

    fn put(&self, out: &mut [u8], x: i64, y: i64, [r, g, b]: [u8; 3]) {
        let [w, h] = self.size.map(|v| v as i64);
        if (0..w).contains(&x) && (0..h).contains(&y) {
            let at = (y * w + x) as usize * 4;
            out[at..at + 3].copy_from_slice(&[b, g, r]);
        }
    }

    fn dot(&self, out: &mut [u8], [x, y]: [f32; 2], color: [u8; 3], large: bool) {
        let r = if large { 2 } else { 1 };
        for dy in -r..=r {
            for dx in -r..=r {
                self.put(out, x as i64 + dx, y as i64 + dy, color);
            }
        }
    }

    fn line(&self, out: &mut [u8], a: [f32; 2], b: [f32; 2], color: [u8; 3]) {
        // Only what is in the picture is walked along.
        let (mut from, mut to) = (0f32, 1f32);
        for k in 0..2 {
            let (d, high) = (b[k] - a[k], self.size[k] as f32);
            if d == 0. {
                if a[k] < 0. || a[k] > high {
                    return;
                }
                continue;
            }
            let (p, q) = (-a[k] / d, (high - a[k]) / d);
            from = from.max(p.min(q));
            to = to.min(p.max(q));
        }
        if from > to {
            return;
        }
        let long = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()) * (to - from);
        let steps = long.ceil() as usize + 1;
        for i in 0..=steps {
            let t = from + (to - from) * i as f32 / steps as f32;
            let [x, y] = [0, 1].map(|k| (a[k] + (b[k] - a[k]) * t).floor() as i64);
            self.put(out, x, y, color);
        }
    }

    /// The corner nearest to a place in the view, and all those in the same place on the texture.
    pub fn pick(&self, chunks: &[(usize, &Chunk)], [x, y]: [f32; 2]) -> Option<BTreeSet<Of>> {
        let all = || {
            chunks
                .iter()
                .flat_map(|(i, c)| c.uvs.iter().enumerate().map(move |(v, uv)| ((*i, v), *uv)))
        };
        let far = |uv: [f32; 2]| {
            let [px, py] = self.to_screen(uv);
            (px - x).hypot(py - y)
        };
        let (_, uv) = all()
            .filter(|(_, uv)| far(*uv) < 10.)
            .min_by(|a, b| far(a.1).total_cmp(&far(b.1)))?;
        let same = |o: [f32; 2]| (0..2).all(|k| (o[k] - uv[k]).abs() < 1. / 8192.);
        Some(all().filter(|(_, o)| same(*o)).map(|(of, _)| of).collect())
    }

    pub fn in_box(&self, chunks: &[(usize, &Chunk)], a: [f32; 2], b: [f32; 2]) -> BTreeSet<Of> {
        let inside = |uv: [f32; 2]| {
            let p = self.to_screen(uv);
            (0..2).all(|k| p[k] >= a[k].min(b[k]) && p[k] <= a[k].max(b[k]))
        };
        let mut out = BTreeSet::new();
        for (i, c) in chunks {
            let own = c.uvs.iter().enumerate().filter(|(_, uv)| inside(**uv));
            out.extend(own.map(|(v, _)| (*i, v)));
        }
        out
    }
}

/// What is done to texture places at once.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Turn {
    Move([f32; 2]),
    /// By an angle, or a size, about a place.
    Rotate(f32, [f32; 2]),
    Scale([f32; 2], [f32; 2]),
    /// To the corners of the texture's pixels.
    Snap([usize; 2]),
}

/// Changes the texture places of some vertices. What the game cannot store stays at the end of what it can.
pub fn change(chunks: &mut [Chunk], of: &BTreeSet<Of>, by: Turn) {
    for (c, v) in of {
        let uv = &mut chunks[*c].uvs[*v];
        let new = match by {
            Turn::Move(d) => [uv[0] + d[0], uv[1] + d[1]],
            Turn::Rotate(angle, at) => {
                let (sin, cos) = angle.to_radians().sin_cos();
                let d = [uv[0] - at[0], uv[1] - at[1]];
                [
                    at[0] + d[0] * cos - d[1] * sin,
                    at[1] + d[0] * sin + d[1] * cos,
                ]
            }
            Turn::Scale(s, at) => [0, 1].map(|k| at[k] + (uv[k] - at[k]) * s[k]),
            Turn::Snap(size) => [0, 1].map(|k| (uv[k] * size[k] as f32).round() / size[k] as f32),
        };
        *uv = new.map(|v| v.clamp(-8., 7.999));
    }
}

/// The box round some texture places.
pub fn bounds(chunks: &[Chunk], of: &BTreeSet<Of>) -> Option<[[f32; 2]; 2]> {
    let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
    for (c, v) in of {
        for k in 0..2 {
            low[k] = low[k].min(chunks[*c].uvs[*v][k]);
            high[k] = high[k].max(chunks[*c].uvs[*v][k]);
        }
    }
    (low[0] <= high[0]).then_some([low, high])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk() -> Chunk {
        Chunk {
            positions: vec![[0.; 3]; 3],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
            triangles: vec![[0, 1, 2]],
            ..Chunk::default()
        }
    }

    #[test]
    fn a_sheet_shows_and_picks_corners() {
        let c = chunk();
        let mut s = Sheet {
            size: [100, 100],
            ..Sheet::default()
        };
        s.frame([0.; 2], [1.; 2]);
        let [x, y] = s.to_screen([1., 0.]);
        assert!(x > 80. && y > 80.);
        let all = [(0, &c)];
        assert_eq!(s.pick(&all, [x + 2., y]).unwrap(), BTreeSet::from([(0, 1)]));
        assert!(s.pick(&all, [70., 40.]).is_none());
        assert_eq!(s.in_box(&all, [0., 0.], [50., 100.]).len(), 2);
        let drawn = s.draw(None, &all, &BTreeSet::from([(0, 1)]), Shading::Textured);
        let at = (y as usize * 100 + x as usize) * 4;
        assert_eq!(drawn[at..at + 3], [CHOSEN[2], CHOSEN[1], CHOSEN[0]]);
        let before = s.to_uv([20., 30.]);
        s.zoom_at([20., 30.], 3.);
        let after = s.to_uv([20., 30.]);
        assert!((before[0] - after[0]).abs() < 1e-4);
    }

    #[test]
    fn corners_are_moved_turned_and_snapped() {
        let mut c = [chunk()];
        let all = BTreeSet::from([(0, 0), (0, 1), (0, 2)]);
        change(&mut c, &all, Turn::Rotate(90., [0.5; 2]));
        assert!((c[0].uvs[0][0] - 1.).abs() < 1e-5 && c[0].uvs[0][1].abs() < 1e-5);
        change(&mut c, &all, Turn::Scale([-1., 1.], [0.5; 2]));
        change(&mut c, &all, Turn::Move([0.26, 0.]));
        change(&mut c, &all, Turn::Snap([4, 4]));
        assert_eq!(bounds(&c, &all), Some([[0.25, 0.], [1.25, 1.]]));
        change(&mut c, &all, Turn::Move([100., 0.]));
        assert_eq!(c[0].uvs[0][0], 7.999);
    }
}
