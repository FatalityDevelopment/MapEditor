//! The map from above with what is on it: the round radar of the page, which turns with the view or keeps north up.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use serde_json::Value;

use crate::{
    actions,
    render::{self, Camera, Light, View},
    scene::{Layer, Scene, threads},
    zipper::{
        mission,
        package::Package,
        points::{Kind, Point},
    },
};

/// The nearest the radar goes: from its middle to its edge.
const NEAREST: f32 = 60.;
/// The background, where the map is not.
const SCREEN: [u8; 3] = [16, 24, 20];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    Friend,
    Enemy,
    Hostage,
    Objective,
    Waypoint,
    Start,
    Action,
}

impl Mark {
    /// How far over the others it is drawn.
    fn rank(self) -> u8 {
        match self {
            Mark::Action => 0,
            Mark::Start => 1,
            Mark::Waypoint => 2,
            Mark::Friend | Mark::Enemy | Mark::Hostage => 3,
            Mark::Objective => 4,
        }
    }

    /// Its size on a radar of 200 pixels.
    fn radius(self) -> f32 {
        match self {
            Mark::Action => 2.5,
            Mark::Start => 3.,
            Mark::Waypoint => 4.,
            Mark::Friend | Mark::Enemy | Mark::Hostage => 3.5,
            Mark::Objective => 5.5,
        }
    }
}

/// What a blip stands for, to go to it.
#[derive(Clone, PartialEq, Debug)]
pub enum Of {
    /// By its name.
    Point(String),
    /// By its name in the tables.
    Objective(String),
    /// By its row.
    Action(usize),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Blip {
    pub mark: Mark,
    pub of: Of,
    pub x: f32,
    pub z: f32,
    pub color: u32,
    pub label: String,
    /// Kept at the edge when it is farther off.
    pub pinned: bool,
}

/// The colour of a point, on the radar and of its pin.
pub fn color_of(p: &Point) -> u32 {
    match (p.kind, p.team) {
        (Kind::Start, 1) => 0x7fb8ff,
        (Kind::Start, 2) => 0xff8a7a,
        (Kind::Start, _) => 0x5fc070,
        (Kind::Waypoint, _) => 0x4d94ff,
        _ => 0xb3b3b3,
    }
}

/// A picture at one size.
struct Sheet {
    size: [usize; 2],
    rgb: Vec<[u8; 3]>,
}

impl Sheet {
    fn half(&self) -> Self {
        let [w, h] = self.size;
        let size = self.size.map(|v| (v / 2).max(1));
        let one = |x: usize, y: usize| self.rgb[y.min(h - 1) * w + x.min(w - 1)];
        let rgb = (0..size[0] * size[1])
            .map(|i| {
                let (x, y) = (i % size[0] * 2, i / size[0] * 2);
                let four = [one(x, y), one(x + 1, y), one(x, y + 1), one(x + 1, y + 1)];
                std::array::from_fn(|k| (four.iter().map(|c| c[k] as u32).sum::<u32>() / 4) as u8)
            })
            .collect();
        Self { size, rgb }
    }
}

/// A picture of the map from above, and the world's room it takes: from its left, right, top and bottom.
pub struct Plan {
    /// At every size, so that it does not flicker as it turns.
    sheets: Vec<Sheet>,
    place: [f32; 4],
    /// What `stamp` said of the map it is of.
    pub stamp: u64,
}

/// A number that is another one when the map looks different from above.
pub fn stamp(p: &Package, scene: &Scene) -> u64 {
    let mut h = DefaultHasher::new();
    p.namespace.hash(&mut h);
    p.guest.as_ref().and_then(|g| g.place()).hash(&mut h);
    let seen = |l| matches!(l, Layer::World | Layer::Props | Layer::Clutter);
    for i in scene.items.iter().filter(|i| seen(i.layer)) {
        // The scene keeps the meshes that did not change.
        (Arc::as_ptr(&i.mesh) as usize).hash(&mut h);
        i.matrix.map(f32::to_bits).hash(&mut h);
    }
    h.finish()
}

impl Plan {
    fn new(size: [usize; 2], rgb: Vec<[u8; 3]>, place: [f32; 4]) -> Self {
        let mut sheets = vec![Sheet { size, rgb }];
        while let Some(s) = sheets.last().filter(|s| s.size[0].min(s.size[1]) > 16) {
            sheets.push(s.half());
        }
        Self {
            sheets,
            place,
            stamp: 0,
        }
    }

    /// The game's own picture where it is known where that goes, else the map drawn from above.
    pub fn of(p: &Package, scene: &Scene) -> Self {
        Self {
            stamp: stamp(p, scene),
            ..Self::own(p).unwrap_or_else(|| Self::drawn(scene))
        }
    }

    /// From its middle to its farther sides.
    pub fn reach(&self) -> f32 {
        let [left, right, top, bottom] = self.place;
        ((right - left).abs().max((bottom - top).abs())) / 2.
    }

    fn own(p: &Package) -> Option<Self> {
        let (halves, from, place) = mission::tactical_map(p)?;
        let place = place?;
        let [a, b] = halves.map(|h| p.texture(&h, Some(&from)).ok().map(|(t, _)| t));
        let (a, b) = (a?, b?);
        let (w, h) = (a.header.width, a.header.height);
        if (b.header.width, b.header.height) != (w, h) || w == 0 {
            return None;
        }
        let row = |t: &[u8], y: usize| -> Vec<[u8; 3]> {
            let row = &t[y * w * 4..(y + 1) * w * 4];
            row.as_chunks::<4>()
                .0
                .iter()
                .map(|p| [p[0], p[1], p[2]])
                .collect()
        };
        let rgb = (0..h)
            .flat_map(|y| [row(&a.rgba, y), row(&b.rgba, y)].concat())
            .collect();
        Some(Self::new([w * 2, h], rgb, place))
    }

    fn drawn(scene: &Scene) -> Self {
        let side = 768;
        let half = [0, 2].map(|k| (scene.max[k] - scene.min[k]) / 2.);
        let half = half[0].max(half[1]).max(1.) * 1.02;
        let middle = [0, 2].map(|k| (scene.max[k] + scene.min[k]) / 2.);
        let mut plan = scene.max;
        (plan[0], plan[2]) = (middle[0] + half, middle[1] + half);
        let low = [middle[0] - half, scene.min[1], middle[1] - half];
        let frame = render::draw(
            scene,
            &View {
                camera: Camera::plan(low, plan),
                size: [side, side],
                background: SCREEN.into(),
                hidden: vec![Layer::Sky, Layer::Points, Layer::Collision],
                light: Light::Unlit,
                ..View::default()
            },
        );
        let rgb = frame.bgra.as_chunks::<4>().0;
        // As if it were on the game's green screen, so that the marks stand out.
        let rgb = rgb.iter().map(|p| {
            let grey = (p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4;
            [grey * 6 / 10, grey * 8 / 10 + 12, grey * 6 / 10].map(|v| v as u8)
        });
        let place = [low[0], plan[0], low[2], plan[2]];
        Self::new(frame.size, rgb.collect(), place)
    }

    /// Its colour at a place, between its pixels, for a radar whose pixels are `pixel` units wide.
    fn at(&self, x: f32, z: f32, pixel: f32) -> Option<[f32; 3]> {
        let [left, right, top, bottom] = self.place;
        let (u, v) = ((x - left) / (right - left), (z - top) / (bottom - top));
        if !((0. ..1.).contains(&u) && (0. ..1.).contains(&v)) {
            return None;
        }
        let many = pixel * self.sheets[0].size[0] as f32 / (right - left).abs();
        let level = many.max(1.).log2() as usize;
        let sheet = &self.sheets[level.min(self.sheets.len() - 1)];
        let [w, h] = sheet.size;
        let (u, v) = ((u * w as f32 - 0.5).max(0.), (v * h as f32 - 0.5).max(0.));
        let (x, y) = (u as usize, v as usize);
        let (fx, fy) = (u.fract(), v.fract());
        let one = |x: usize, y: usize| sheet.rgb[y.min(h - 1) * w + x.min(w - 1)];
        let four = [one(x, y), one(x + 1, y), one(x, y + 1), one(x + 1, y + 1)];
        Some(std::array::from_fn(|k| {
            let [a, b, c, d] = four.map(|p| p[k] as f32);
            let (over, under) = (a + (b - a) * fx, c + (d - c) * fx);
            over + (under - over) * fy
        }))
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn has(text: &str, words: &[&str]) -> bool {
    let text = text.to_lowercase();
    words.iter().any(|w| text.contains(w))
}

/// Everything the radar marks. `tables` and `acts` are what `mission::tables` and `mission::actions` give.
pub fn blips(scene: &Scene, tables: &Value, acts: &Value) -> Vec<Blip> {
    let mut out: Vec<Blip> = Vec::new();
    let mut taken = vec![false; scene.points.len()];
    for a in tables["actors"].as_array().into_iter().flatten() {
        let starts = a["starts"].as_array().into_iter().flatten();
        let start = starts
            .filter_map(|s| {
                let name = text(&s["point"]);
                scene
                    .points
                    .iter()
                    .position(|p| p.name.eq_ignore_ascii_case(name))
            })
            .find(|i| !taken[*i]);
        let Some(i) = start else { continue };
        taken[i] = true;
        let p = &scene.points[i];
        let (kind, model) = (
            text(&a["character"]["character"]),
            text(&a["character"]["model"]),
        );
        let label = [text(&a["name"]), kind, &p.name];
        let (mark, color) = if has(model, &["seal"]) || has(kind, &["seal", "jungle_"]) {
            (Mark::Friend, 0x7fe0a0)
        } else if has(
            &format!("{kind} {}", label[0]),
            &["hostage", "informant", "civ", "vip", "escort"],
        ) {
            (Mark::Hostage, 0xffe08a)
        } else {
            (Mark::Enemy, 0xff5040)
        };
        out.push(Blip {
            mark,
            of: Of::Point(p.name.clone()),
            x: p.x,
            z: p.z,
            color,
            label: label
                .into_iter()
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .into(),
            pinned: false,
        });
    }
    for (p, _) in scene.points.iter().zip(&taken).filter(|(_, t)| !**t) {
        let mark = match p.kind {
            Kind::Waypoint => Mark::Waypoint,
            Kind::Start => Mark::Start,
            _ => continue,
        };
        out.push(Blip {
            mark,
            of: Of::Point(p.name.clone()),
            x: p.x,
            z: p.z,
            color: color_of(p),
            label: p.name.clone(),
            pinned: mark == Mark::Waypoint,
        });
    }
    for o in objectives(tables) {
        if !out
            .iter()
            .any(|b| b.mark == Mark::Objective && (b.x, b.z) == (o.x, o.z))
        {
            out.push(o);
        }
    }
    for (kind, label, [x, _, z], row) in action_marks(acts) {
        out.push(Blip {
            mark: Mark::Action,
            of: Of::Action(row),
            x,
            z,
            color: kind.color(),
            label,
            pinned: false,
        });
    }
    // What matters most is drawn last, over the rest.
    out.sort_by_key(|b| b.mark.rank());
    out
}

/// The objectives that have a place.
pub fn objectives(tables: &Value) -> Vec<Blip> {
    let rows = tables["objectives"].as_array().into_iter().flatten();
    rows.filter_map(|o| {
        let at = |k: usize| o["location"][k].as_f64().map(|v| v as f32);
        let name = text(&o["name"]);
        let title = tables["texts"][name].as_str().unwrap_or(name);
        Some(Blip {
            mark: Mark::Objective,
            of: Of::Objective(name.to_owned()),
            x: at(0)?,
            z: at(1)?,
            color: 0xffd23e,
            label: title.to_owned(),
            pinned: o["secondary"] != true,
        })
    })
    .collect()
}

/// The actions on what the map has: the kind, a label, where its mark stands and the row.
pub fn action_marks(acts: &Value) -> Vec<(actions::Kind, String, [f32; 3], usize)> {
    let targets: Vec<&Value> = acts["targets"].as_array().into_iter().flatten().collect();
    let rows = acts["rows"].as_array().into_iter().flatten().enumerate();
    rows.filter_map(|(row, r)| {
        let fields = r.as_object()?;
        let node = actions::first(fields, "node");
        let on = targets
            .iter()
            .find(|t| text(&t["name"]).eq_ignore_ascii_case(&node))?;
        let at = |k: usize| on["anchor"][k].as_f64().map(|v| v as f32);
        let kind = actions::Kind::of(fields);
        Some((
            kind,
            format!("{}: {node}", kind.label()),
            [at(0)?, at(1)?, at(2)?],
            row,
        ))
    })
    .collect()
}

/// The part of the map the radar shows, and which way up.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Dial {
    /// The place in its middle.
    pub center: [f32; 2],
    /// The way that is up, as a camera's.
    pub yaw: f32,
    /// From its middle to its edge.
    pub range: f32,
}

impl Dial {
    /// About the camera, but never so far off the map that there is little of it to see.
    pub fn new(plan: &Plan, camera: &Camera, range: f32, north_up: bool) -> Self {
        let range = Self::fit(plan, range);
        let [left, right, top, bottom] = plan.place;
        let keep = |v: f32, a: f32, b: f32| {
            let (low, high) = (a.min(b), a.max(b));
            // Near the camera it is in the middle; the more is shown, the more the map is.
            let half = (high - low) / 2.;
            let inside = half * (range / half.max(1e-3)).min(1.).powi(2);
            v.min(high - inside).max(low + inside)
        };
        Self {
            center: [
                keep(camera.eye[0], left, right),
                keep(camera.eye[2], top, bottom),
            ],
            yaw: if north_up { 0. } else { camera.yaw },
            range,
        }
    }

    /// The range that shows all of the map.
    pub fn whole(plan: &Plan) -> f32 {
        plan.reach().max(NEAREST) * 1.1
    }

    /// The nearest range there is to one.
    pub fn fit(plan: &Plan, range: f32) -> f32 {
        range.clamp(NEAREST, Self::whole(plan) * 1.5)
    }

    /// Where a place is, from the middle, on a radar of this radius.
    pub fn at(&self, x: f32, z: f32, radius: f32) -> [f32; 2] {
        let scale = radius / self.range;
        let (dx, dz) = ((x - self.center[0]) * scale, (z - self.center[1]) * scale);
        let (s, c) = self.yaw.to_radians().sin_cos();
        [dx * c - dz * s, dx * s + dz * c]
    }

    /// The place in the world under a pixel, counted from the middle.
    pub fn to_world(&self, [px, py]: [f32; 2], radius: f32) -> [f32; 2] {
        let scale = radius / self.range;
        let (s, c) = self.yaw.to_radians().sin_cos();
        [
            self.center[0] + (px * c + py * s) / scale,
            self.center[1] + (py * c - px * s) / scale,
        ]
    }

    /// Where north is on the edge.
    pub fn north(&self, radius: f32) -> [f32; 2] {
        let (s, c) = self.yaw.to_radians().sin_cos();
        [s * radius, -c * radius]
    }

    /// Where a blip is drawn, and whether it is farther off than that: kept at the edge.
    fn blip(&self, b: &Blip, radius: f32) -> Option<([f32; 2], bool)> {
        let at = self.at(b.x, b.z, radius);
        let (kept, off) = keep_in(at, radius * 0.93);
        (!off || b.pinned).then_some((kept, off))
    }

    /// The blips at most `within` from a pixel, the nearest first.
    pub fn near(&self, blips: &[Blip], at: [f32; 2], radius: f32, within: f32) -> Vec<usize> {
        let mut out: Vec<(f32, usize)> = blips
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let ([x, y], _) = self.blip(b, radius)?;
                let far = (x - at[0]).hypot(y - at[1]);
                (far <= within).then_some((far, i))
            })
            .collect();
        // Of two in one place the one on top, which is the later.
        out.sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
        out.into_iter().map(|(_, i)| i).collect()
    }
}

/// A place no farther from the middle than `edge`, and whether it was.
fn keep_in([x, y]: [f32; 2], edge: f32) -> ([f32; 2], bool) {
    let far = x.hypot(y);
    match far > edge {
        true => ([x / far * edge, y / far * edge], true),
        false => ([x, y], false),
    }
}

/// What is drawn on the map.
pub struct Shown<'a> {
    pub blips: &'a [Blip],
    /// The blip under the mouse.
    pub hover: Option<usize>,
    /// Where what is selected stands.
    pub selected: &'a [[f32; 2]],
    pub camera: &'a Camera,
    /// Half of how much the camera sees from left to right, in degrees.
    pub sight: f32,
}

/// A picture that shapes with smooth edges are drawn into, counted from its middle.
struct Canvas {
    side: usize,
    /// Red, green and blue.
    rgb: Vec<[f32; 3]>,
}

impl Canvas {
    /// Fills what `inside` says how far it is inside of, in pixels, around a place.
    fn shape(
        &mut self,
        [x, y]: [f32; 2],
        reach: f32,
        color: [f32; 3],
        alpha: f32,
        inside: impl Fn(f32, f32) -> f32,
    ) {
        let half = self.side as f32 / 2.;
        let span = |v: f32| {
            let low = (v + half - reach - 1.).max(0.) as usize;
            let high = (v + half + reach + 2.).clamp(0., self.side as f32) as usize;
            low..high
        };
        for py in span(y) {
            for px in span(x) {
                let (dx, dy) = (px as f32 + 0.5 - half - x, py as f32 + 0.5 - half - y);
                let part = (inside(dx, dy) + 0.5).clamp(0., 1.) * alpha;
                if part > 0. {
                    let c = &mut self.rgb[py * self.side + px];
                    for (c, to) in c.iter_mut().zip(color) {
                        *c += (to - *c) * part;
                    }
                }
            }
        }
    }
}

/// How far inside the shape of a mark a place is.
fn inside(mark: Mark, r: f32, dx: f32, dy: f32) -> f32 {
    match mark {
        // A diamond for what is to be done, a square for what can be, else a dot.
        Mark::Objective | Mark::Waypoint => {
            (r - dx.abs() - dy.abs()) * std::f32::consts::FRAC_1_SQRT_2
        }
        Mark::Action => r - dx.abs().max(dy.abs()),
        _ => r - dx.hypot(dy),
    }
}

/// The radar, `side` pixels wide. Blue, green, red and alpha.
pub fn draw(plan: &Plan, dial: &Dial, shown: &Shown, side: usize) -> Vec<u8> {
    let radius = side as f32 / 2.;
    let part = side as f32 / 200.;
    let pixel = dial.range / radius;
    let mut on = Canvas {
        side,
        rgb: vec![SCREEN.map(f32::from); side * side],
    };
    let rows = side.div_ceil(threads()).max(1);
    std::thread::scope(|s| {
        for (n, part) in on.rgb.chunks_mut(side.max(1) * rows).enumerate() {
            s.spawn(move || {
                for (i, c) in part.iter_mut().enumerate() {
                    let p = [i % side, i / side + n * rows].map(|v| v as f32 + 0.5 - radius);
                    if p[0].hypot(p[1]) <= radius {
                        let [x, z] = dial.to_world(p, radius);
                        if let Some(color) = plan.at(x, z, pixel) {
                            *c = color;
                        }
                    }
                }
            });
        }
    });
    // Where the camera is, and what it sees: a fan that fades.
    let (eye, off) = keep_in(
        dial.at(shown.camera.eye[0], shown.camera.eye[2], radius),
        radius * 0.93,
    );
    let (s, c) = (shown.camera.yaw - dial.yaw).to_radians().sin_cos();
    // To the camera's right and ahead of it.
    let own = |dx: f32, dy: f32| (dx * c - dy * s, -(dx * s + dy * c));
    let long = 70. * part;
    let (sin, cos) = shown.sight.clamp(1., 89.).to_radians().sin_cos();
    const STEPS: usize = 7;
    for step in 1..=STEPS {
        let long = long * step as f32 / STEPS as f32;
        on.shape(eye, long, [255.; 3], 0.05, |dx, dy| {
            let (right, ahead) = own(dx, dy);
            (long - dx.hypot(dy)).min(ahead * sin - right.abs() * cos)
        });
    }
    for [x, z] in shown.selected {
        let (at, _) = keep_in(dial.at(*x, *z, radius), radius * 0.93);
        let r = 7. * part;
        let ring = move |wide: f32| move |dx: f32, dy: f32| wide - (dx.hypot(dy) - r).abs();
        on.shape(at, r + 3. * part, [0.; 3], 0.6, ring(2. * part));
        on.shape(at, r + 3. * part, [255., 176., 48.], 1., ring(part));
    }
    let hover = shown.hover.and_then(|i| Some((i, shown.blips.get(i)?)));
    let all = shown.blips.iter().enumerate();
    for (i, b) in all.chain(hover) {
        let Some((at, off)) = dial.blip(b, radius) else {
            continue;
        };
        let larger = match (shown.hover == Some(i), off) {
            (true, _) => 1.5,
            (_, true) => 0.75,
            _ => 1.,
        };
        let r = b.mark.radius() * part * larger;
        let color = [16, 8, 0].map(|k| (b.color >> k & 255) as f32);
        let line = 1.2 * part;
        // What is off the radar is fainter.
        let alpha = if off { 0.7 } else { 1. };
        on.shape(at, r + 2. * line, [0.; 3], 0.85 * alpha, |dx, dy| {
            inside(b.mark, r, dx, dy) + line
        });
        on.shape(at, r, color, alpha, |dx, dy| inside(b.mark, r, dx, dy));
    }
    // The camera itself: an arrow.
    let arrow = |r: f32| {
        move |dx: f32, dy: f32| {
            let (right, ahead) = own(dx, dy);
            let side = (r - ahead - right.abs() * 2.2) * 0.41;
            side.min(ahead + right.abs() * -0.5 + r * 0.55)
        }
    };
    let r = if off { 6. } else { 8. } * part;
    on.shape(eye, r * 2., [0.; 3], 0.8, move |dx, dy| {
        arrow(r)(dx, dy) + 1.5 * part
    });
    on.shape(eye, r * 2., [255.; 3], 1., arrow(r));

    let edge = [90., 130., 100.];
    let mut out = Vec::with_capacity(side * side * 4);
    for (i, c) in on.rgb.iter().enumerate() {
        let [x, y] = [i % side, i / side].map(|v| v as f32 + 0.5 - radius);
        let in_by = radius - x.hypot(y);
        let rim = (1.5 * part + 0.5 - in_by).clamp(0., 1.);
        let [r, g, b] = std::array::from_fn(|k| (c[k] + (edge[k] - c[k]) * rim) as u8);
        out.extend([b, g, r, ((in_by + 0.5).clamp(0., 1.) * 240.) as u8]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    #[test]
    fn marks_the_map_from_above() {
        let dir = Folder::new("radar");
        let p = Package::open(&dir.zdb()).unwrap();
        let s = Scene::build(&p, None).unwrap();
        let (tables, acts) = (mission::tables(&p).unwrap(), mission::actions(&p).unwrap());
        let all = blips(&s, &tables, &acts);
        let find = |m: Mark| all.iter().find(|b| b.mark == m).unwrap();
        assert_eq!(find(Mark::Enemy).label, "guard1");
        assert_eq!(
            (find(Mark::Objective).x, find(Mark::Objective).z),
            (10., 20.)
        );
        assert_eq!(find(Mark::Objective).label, "Find the crate");
        assert!((find(Mark::Action).x - 10.).abs() < 1.1);
        // What matters most is over the rest.
        assert_eq!(all.last().unwrap().mark, Mark::Objective);
        assert!(all.iter().any(|b| b.of == Of::Action(0)));

        let plan = Plan::of(&p, &s);
        assert!(plan.at(0., 0., 1.).is_some() && plan.at(5000., 0., 1.).is_none());
        assert_eq!(plan.stamp, stamp(&p, &s));
        let camera = Camera {
            yaw: 90.,
            ..Camera::default()
        };
        // Looking along -X: what is there is up.
        let dial = Dial::new(&plan, &camera, 100., false);
        let [x, y] = dial.at(dial.center[0] - 50., dial.center[1], 100.);
        assert!(x.abs() < 1e-3 && (y + 50.).abs() < 1e-3);
        let [x, z] = dial.to_world([x, y], 100.);
        assert!((x - dial.center[0] + 50.).abs() < 1e-3 && (z - dial.center[1]).abs() < 1e-3);
        // North is to the right then.
        let [x, y] = dial.north(100.);
        assert!((x - 100.).abs() < 1e-3 && y.abs() < 1e-3);
        assert_eq!(Dial::new(&plan, &camera, 100., true).yaw, 0.);

        // From far off the map it still shows the map, with the camera at the edge.
        let away = Camera {
            eye: [9000., 500., -9000.],
            ..camera
        };
        let whole = Dial::new(&plan, &away, Dial::whole(&plan), false);
        assert!(whole.center.iter().all(|v| v.abs() < plan.reach()));
        for corner in [plan.place[0], plan.place[1]] {
            let [x, _] = whole.at(whole.center[0], corner, 100.);
            assert!(x.abs() < 100.);
        }

        // A blip is found from beside it, the one on top first.
        let i = all.len() - 1;
        let at = whole.at(all[i].x, all[i].z, 100.);
        let near = whole.near(&all, [at[0] + 1., at[1]], 100., 6.);
        assert!(near.contains(&i));
        assert!(whole.near(&all, [at[0] + 500., at[1]], 100., 6.).is_empty());

        let shown = |hover| Shown {
            blips: &all,
            hover,
            selected: &[[10., 20.]],
            camera: &away,
            sight: 40.,
        };
        let picture = draw(&plan, &whole, &shown(None), 200);
        assert_eq!((picture.len(), picture[3]), (200 * 200 * 4, 0));
        assert_ne!(picture, draw(&plan, &whole, &shown(Some(i)), 200));
    }

    #[test]
    fn the_camera_sees_the_way_it_looks_with_north_up() {
        let rgb = vec![[0; 3]; 32 * 32];
        let plan = Plan::new([32; 2], rgb, [-100., 100., -100., 100.]);
        // West, and north-east.
        for (yaw, [x, y]) in [(90., [-1., 0.]), (315., [0.7, -0.7])] {
            let camera = Camera {
                yaw,
                ..Camera::default()
            };
            let dial = Dial::new(&plan, &camera, 100., true);
            let shown = Shown {
                blips: &[],
                hover: None,
                selected: &[],
                camera: &camera,
                sight: 30.,
            };
            let picture = draw(&plan, &dial, &shown, 200);
            let at = |far: f32| {
                let [x, y] = [x, y].map(|v| (100. + v * far) as usize);
                picture[(y * 200 + x) * 4]
            };
            assert!(at(35.) > 20 && at(-35.) == 0, "{yaw}");
        }
    }

    #[test]
    fn the_plan_is_known_to_be_old_when_something_moved() {
        let dir = Folder::new("radar-stamp");
        let p = Package::open(&dir.zdb()).unwrap();
        let mut s = Scene::build(&p, None).unwrap();
        let before = stamp(&p, &s);
        let again = Scene::build(&p, Some(&s)).unwrap();
        assert_eq!(stamp(&p, &again), before);
        s.items[1].matrix[12] += 5.;
        assert_ne!(stamp(&p, &s), before);
    }
}
