//! Draws a map to a picture on the processor, on all its cores: textured triangles with their own colours, cut-outs,
//! blending, lines, and an outline round what is selected. Every pixel also knows what it shows and how far that is,
//! so finding what is under the mouse, and where, is a look-up.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use crate::{
    matrix::{Matrix, Vec3, apply, position_of},
    scene::{
        Layer, Mesh, Part, Picture, Scene, Target, cross, dot, largest_scale, length, sub, threads,
    },
};

const NEAR: f32 = 0.2;
/// Rows a thread draws at a time.
const BAND: usize = 16;
const NOTHING: u32 = 0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Camera {
    pub eye: Vec3,
    /// Degrees; 0 looks along -Z, and more turns to the left.
    pub yaw: f32,
    /// Degrees above the horizon.
    pub pitch: f32,
    /// From the top of the picture to its bottom, in degrees.
    pub fov: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            eye: [0.; 3],
            yaw: 0.,
            pitch: 0.,
            fov: 60.,
        }
    }
}

impl Camera {
    /// Looks straight down on a box from so far that it is seen as on a plan: north up, all of it.
    pub fn plan(min: Vec3, max: Vec3) -> Self {
        let half = (max[0] - min[0]).max(max[2] - min[2]) / 2.;
        let fov = 1f32;
        Self {
            eye: [
                (min[0] + max[0]) / 2.,
                max[1] + half / (fov / 2.).to_radians().tan(),
                (min[2] + max[2]) / 2.,
            ],
            yaw: 0.,
            pitch: -90.,
            fov,
        }
    }

    /// Looks at a box from above one of its corners.
    pub fn framing(min: Vec3, max: Vec3) -> Self {
        let mut c = Self {
            eye: [0.; 3],
            yaw: 35.,
            pitch: -35.,
            fov: 60.,
        };
        c.frame(min, max);
        c
    }

    /// Moves back from the box's middle until all of it is seen.
    pub fn frame(&mut self, min: Vec3, max: Vec3) {
        self.frame_in(min, max, [1, 1]);
    }

    /// The same for a picture of this size: one that is higher than wide sees less to its sides.
    pub fn frame_in(&mut self, min: Vec3, max: Vec3, size: [usize; 2]) {
        let middle: Vec3 = std::array::from_fn(|k| (min[k] + max[k]) / 2.);
        let radius = length(sub(max, middle)).max(1.);
        let narrow = (size[0] as f32 / size[1].max(1) as f32).clamp(0.05, 1.);
        let half = ((self.fov.to_radians() / 2.).tan() * narrow).atan();
        let away = radius / half.sin();
        let f = self.forward();
        self.eye = std::array::from_fn(|k| middle[k] - f[k] * away);
    }

    pub fn forward(&self) -> Vec3 {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.to_radians());
        [
            -yaw.sin() * pitch.cos(),
            pitch.sin(),
            -yaw.cos() * pitch.cos(),
        ]
    }

    pub fn right(&self) -> Vec3 {
        let yaw = self.yaw.to_radians();
        [yaw.cos(), 0., -yaw.sin()]
    }

    pub fn up(&self) -> Vec3 {
        cross(self.right(), self.forward())
    }

    /// Moves by so much right, up (the world's) and forward.
    pub fn go(&mut self, right: f32, up: f32, forward: f32) {
        let (r, f) = (self.right(), self.forward());
        for k in 0..3 {
            self.eye[k] += r[k] * right + f[k] * forward;
        }
        self.eye[1] += up;
    }

    pub fn turn(&mut self, yaw: f32, pitch: f32) {
        self.yaw = (self.yaw + yaw).rem_euclid(360.);
        self.pitch = (self.pitch + pitch).clamp(-89., 89.);
    }

    /// Turns towards a place.
    pub fn look_at(&mut self, p: Vec3) {
        let d = sub(p, self.eye);
        if length(d) > 1e-6 {
            self.yaw = (-d[0]).atan2(-d[2]).to_degrees().rem_euclid(360.);
            self.pitch = d[1].atan2(d[0].hypot(d[2])).to_degrees().clamp(-89., 89.);
        }
    }

    /// Goes round a place: turns, with the place staying where it is in the picture.
    pub fn orbit(&mut self, around: Vec3, yaw: f32, pitch: f32) {
        let d = sub(around, self.eye);
        let far = [self.right(), self.up(), self.forward()].map(|a| dot(a, d));
        self.turn(yaw, pitch);
        let axes = [self.right(), self.up(), self.forward()];
        self.eye =
            std::array::from_fn(|k| around[k] - (0..3).map(|a| axes[a][k] * far[a]).sum::<f32>());
    }

    fn eye_space(&self, size: [usize; 2]) -> Eye {
        let half = [size[0] as f32 / 2., size[1] as f32 / 2.];
        Eye {
            eye: self.eye,
            axes: [self.right(), self.up(), self.forward()],
            half,
            focal: half[1] / (self.fov.to_radians() / 2.).tan(),
        }
    }

    /// Where a place is in a picture of this size, and how far, when it is in front.
    pub fn project(&self, p: Vec3, size: [usize; 2]) -> Option<[f32; 3]> {
        let e = self.eye_space(size);
        let v = e.view(p);
        (v[2] > NEAR).then(|| {
            let [x, y] = e.screen(v);
            [x, y, v[2]]
        })
    }

    /// The direction through a pixel; its length is 1 along the way the camera looks.
    pub fn ray(&self, x: f32, y: f32, size: [usize; 2]) -> Vec3 {
        let e = self.eye_space(size);
        let (r, u) = ((x - e.half[0]) / e.focal, (e.half[1] - y) / e.focal);
        std::array::from_fn(|k| e.axes[0][k] * r + e.axes[1][k] * u + e.axes[2][k])
    }
}

struct Eye {
    eye: Vec3,
    /// Right, up and forward.
    axes: [Vec3; 3],
    half: [f32; 2],
    focal: f32,
}

impl Eye {
    fn view(&self, p: Vec3) -> Vec3 {
        let d = sub(p, self.eye);
        self.axes.map(|a| dot(a, d))
    }

    fn screen(&self, v: Vec3) -> [f32; 2] {
        [
            self.half[0] + v[0] * self.focal / v[2],
            self.half[1] - v[1] * self.focal / v[2],
        ]
    }

    /// Whether any of a ball can be in the picture.
    fn sees(&self, center: Vec3, radius: f32) -> bool {
        let v = self.view(center);
        v[2] + radius > NEAR
            && (0..2).all(|k| {
                let slope = (self.focal.powi(2) + self.half[k].powi(2)).sqrt();
                v[k].abs() * self.focal - v[2] * self.half[k] < radius * slope
            })
    }
}

/// A line in the world.
#[derive(Clone, Debug)]
pub struct Line {
    pub from: Vec3,
    pub to: Vec3,
    pub color: [u8; 3],
    /// In pixels.
    pub width: f32,
    /// Not hidden by what is before it.
    pub on_top: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Shading {
    #[default]
    Textured,
    /// Without pictures.
    Solid,
    /// Only the edges of the triangles.
    Wire,
    /// Everything can be seen through.
    Xray,
}

impl Shading {
    pub const ALL: [(Shading, &'static str); 4] = [
        (Shading::Textured, "Textured"),
        (Shading::Solid, "Solid"),
        (Shading::Wire, "Wireframe"),
        (Shading::Xray, "X-ray"),
    ];
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Light {
    /// The light in the model's own colours, as the game has it.
    #[default]
    Baked,
    /// From the camera, whatever the model's colours are.
    Studio,
    /// Everything as bright as its picture.
    Unlit,
}

impl Light {
    pub const ALL: [(Light, &'static str); 3] = [
        (Light::Baked, "Baked"),
        (Light::Studio, "Studio"),
        (Light::Unlit, "Unlit"),
    ];
}

/// What is behind a scene.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Background {
    Plain([u8; 3]),
    /// Blue paper with a fine grid, lighter towards the middle: dark models are easier to see on it. How many
    /// pixels a point of it is, so that its squares are the same size however large the picture.
    Blueprint(f32),
}

impl Default for Background {
    fn default() -> Self {
        Self::Plain([0; 3])
    }
}

impl From<[u8; 3]> for Background {
    fn from(color: [u8; 3]) -> Self {
        Self::Plain(color)
    }
}

/// The blueprint's paper in the middle, and at the edges.
pub const PAPER: [u8; 3] = [0x1F, 0x4A, 0x7A];
const PAPER_EDGE: [u8; 3] = [0x17, 0x3A, 0x62];
/// Its lines: every so many points, their colour, and how much of it there is.
const RULES: [(f32, [f32; 3], f32); 2] = [
    (16., [190., 220., 255.], 0.10),
    (80., [205., 230., 255.], 0.24),
];

impl Background {
    /// Fills rows of a picture, from its row `first`.
    fn fill(self, bgra: &mut [u8], [w, h]: [usize; 2], first: usize) {
        let scale = match self {
            Self::Plain([r, g, b]) => {
                bgra.as_chunks_mut().0.fill([b, g, r, 255]);
                return;
            }
            Self::Blueprint(scale) => scale.max(0.1),
        };
        // A line is a point wide; one thinner than a pixel is fainter instead.
        let wide = (scale.round() as usize).max(1);
        let ruled = |size: usize, every: f32| {
            let mut on = vec![false; size];
            for k in 0.. {
                let at = (k as f32 * every * scale).round() as usize;
                if at >= size {
                    break;
                }
                on[at..(at + wide).min(size)].fill(true);
            }
            on
        };
        let rules = RULES.map(|(every, color, part)| {
            (
                ruled(w, every),
                ruled(h, every),
                color,
                part * scale.min(1.),
            )
        });
        let (mx, my) = (w as f32 / 2., h as f32 / 2.);
        let far = mx.hypot(my);
        for (row, line) in bgra.chunks_mut(w * 4).enumerate() {
            let y = first + row;
            for (x, p) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (dx, dy) = (x as f32 + 0.5 - mx, y as f32 + 0.5 - my);
                let out = (dx * dx + dy * dy).sqrt() / far;
                let mut c: [f32; 3] = std::array::from_fn(|k| {
                    let (a, b) = (f32::from(PAPER[k]), f32::from(PAPER_EDGE[k]));
                    a + (b - a) * out
                });
                for (across, down, color, part) in &rules {
                    if across[x] || down[y] {
                        for (c, to) in c.iter_mut().zip(color) {
                            *c += (to - *c) * part;
                        }
                    }
                }
                let [r, g, b] = c.map(|v| v.round() as u8);
                *p = [b, g, r, 255];
            }
        }
    }
}

/// How to draw a scene.
#[derive(Clone, Default)]
pub struct View {
    pub camera: Camera,
    pub size: [usize; 2],
    pub background: Background,
    pub hidden: Vec<Layer>,
    /// Items that are not drawn, by their places.
    pub unseen: HashSet<usize>,
    pub shading: Shading,
    pub light: Light,
    /// The edges of the triangles over what is drawn.
    pub edges: bool,
    pub selected: Vec<Target>,
    pub outline: [u8; 3],
    /// Where things stand instead, while they are dragged.
    pub moved: HashMap<usize, Matrix>,
    pub lines: Vec<Line>,
    /// What stands at an item and is chosen with it, wherever it is itself hidden: the characters at the points.
    pub people: Vec<(usize, Arc<Mesh>, Matrix)>,
    /// What is about to be placed: seen through, and not in the way of what is under it.
    pub extra: Vec<(Arc<Mesh>, Matrix)>,
}

pub struct Frame {
    pub size: [usize; 2],
    /// Blue, green, red and alpha, the top row first.
    pub bgra: Vec<u8>,
    camera: Camera,
    /// What each pixel shows: an item's place and one more, or nothing.
    ids: Vec<u32>,
    /// One over how far it is.
    depth: Vec<f32>,
}

impl Frame {
    /// The camera it was drawn with, which may have moved on since.
    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// The item at a pixel that `wanted` says yes to, else the nearest one at most `reach` pixels beside it: small
    /// things are hard to hit.
    pub fn item_near(
        &self,
        x: f32,
        y: f32,
        reach: f32,
        wanted: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let far = reach.ceil() as i32;
        let mut best: Option<(i32, usize)> = None;
        for dy in -far..=far {
            for dx in -far..=far {
                let away = dx * dx + dy * dy;
                if away as f32 > reach * reach || best.is_some_and(|b| b.0 <= away) {
                    continue;
                }
                if let Some(i) = self.item_at(x + dx as f32, y + dy as f32)
                    && wanted(i)
                {
                    best = Some((away, i));
                }
            }
        }
        best.map(|b| b.1)
    }

    /// Whether something stands before a place, by more than what may be the thing there itself.
    pub fn hides(&self, p: Vec3) -> bool {
        let Some([x, y, far]) = self.camera.project(p, self.size) else {
            return false;
        };
        let depth = self.at(x, y).map_or(0., |i| self.depth[i]);
        depth > 0. && 1. / depth < far - (4. + far * 0.03)
    }

    /// The item at a pixel.
    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        (self.id(x, y) != NOTHING).then(|| self.id(x, y) as usize - 1)
    }

    fn at(&self, x: f32, y: f32) -> Option<usize> {
        let [w, h] = self.size;
        (x >= 0. && y >= 0. && x < w as f32 && y < h as f32).then(|| y as usize * w + x as usize)
    }

    fn id(&self, x: f32, y: f32) -> u32 {
        self.at(x, y).map_or(NOTHING, |i| self.ids[i])
    }

    /// The place in the world a pixel shows.
    pub fn place_at(&self, x: f32, y: f32) -> Option<Vec3> {
        let depth = self.at(x, y).map(|i| self.depth[i]).filter(|d| *d > 0.)?;
        let ray = self.camera.ray(x, y, self.size);
        Some(std::array::from_fn(|k| self.camera.eye[k] + ray[k] / depth))
    }
}

/// A corner in the camera's space, then on the screen.
#[derive(Clone, Copy)]
struct Corner {
    at: Vec3,
    /// u, v, red, green, blue and alpha.
    of: [f32; 6],
}

/// A value over the screen, as `x * dx + y * dy + c`.
#[derive(Clone, Copy, Default)]
struct Plane {
    dx: f32,
    dy: f64,
    c: f64,
}

struct Shape<'a> {
    /// The corners, the highest first.
    points: [[f64; 2]; 3],
    /// One over the distance, then u, v and the colours over it.
    planes: [Plane; 7],
    picture: Option<&'a Picture>,
    /// How many of the picture's pixels go into one on the screen, at a distance of 1.
    detail: f32,
    alpha_test: f32,
    id: u32,
}

#[derive(Default)]
struct Bin<'a> {
    solid: Vec<Shape<'a>>,
    /// With its distance: drawn from the back.
    blended: Vec<(f32, Shape<'a>)>,
    /// The shapes in each band of rows.
    bands: Vec<Vec<u32>>,
}

pub fn draw(scene: &Scene, view: &View) -> Frame {
    let size = [view.size[0].max(1), view.size[1].max(1)];
    let eye = view.camera.eye_space(size);
    let [width, height] = size;
    let bands = height.div_ceil(BAND);

    let ghost = View {
        shading: Shading::Xray,
        ..view.clone()
    };
    // The parts that may be seen, shared out by how many triangles they have.
    let mut parts: Vec<(u32, &Part, Matrix)> = Vec::new();
    for (i, item) in scene.items.iter().enumerate() {
        if view.hidden.contains(&item.layer) || view.unseen.contains(&i) {
            continue;
        }
        let matrix = *view.moved.get(&i).unwrap_or(&item.matrix);
        let scale = largest_scale(&matrix);
        parts.extend(
            item.mesh
                .parts
                .iter()
                .filter(|p| !(p.sky && view.hidden.contains(&Layer::Sky)))
                .filter(|p| eye.sees(apply(&matrix, p.center), p.radius * scale))
                .map(|p| (i as u32 + 1, p, matrix)),
        );
    }
    for (i, mesh, matrix) in &view.people {
        let scale = largest_scale(matrix);
        let seen = |p: &&Part| eye.sees(apply(matrix, p.center), p.radius * scale);
        let all = mesh.parts.iter().filter(seen);
        parts.extend(all.map(|p| (*i as u32 + 1, p, *matrix)));
    }
    let wires = view.edges || view.shading == Shading::Wire;
    let edges: Vec<(&Part, Matrix)> = match wires {
        true => parts.iter().map(|(_, p, m)| (*p, *m)).collect(),
        false => Vec::new(),
    };
    if view.shading == Shading::Wire {
        parts.clear();
    }
    for (mesh, matrix) in &view.extra {
        parts.extend(mesh.parts.iter().map(|p| (NOTHING, p, *matrix)));
    }
    let next = Mutex::new(parts.chunks(8));
    let done = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads() {
            s.spawn(|| {
                let mut bin = Bin {
                    bands: vec![Vec::new(); bands],
                    ..Bin::default()
                };
                loop {
                    let Some(some) = next.lock().unwrap().next() else {
                        break;
                    };
                    for (id, part, matrix) in some {
                        let view = if *id == NOTHING { &ghost } else { view };
                        add_part(&mut bin, &eye, view, part, matrix, *id);
                    }
                }
                done.lock().unwrap().push(bin);
            });
        }
    });
    let mut bins = done.into_inner().unwrap();
    let mut blended: Vec<(f32, Shape)> =
        bins.iter_mut().flat_map(|b| b.blended.drain(..)).collect();
    blended.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut bgra = vec![0; width * height * 4];
    let mut ids = vec![NOTHING; width * height];
    let mut depth = vec![0f32; width * height];
    let rows = Mutex::new(
        bgra.chunks_mut(width * 4 * BAND)
            .zip(ids.chunks_mut(width * BAND))
            .zip(depth.chunks_mut(width * BAND))
            .enumerate(),
    );
    std::thread::scope(|s| {
        for _ in 0..threads() {
            s.spawn(|| {
                loop {
                    let Some((n, ((bgra, ids), depth))) = rows.lock().unwrap().next() else {
                        break;
                    };
                    view.background.fill(bgra, size, n * BAND);
                    let mut band = Rows {
                        first: n * BAND,
                        width,
                        bgra,
                        ids,
                        depth,
                    };
                    for bin in &bins {
                        for i in &bin.bands[n] {
                            band.fill::<false>(&bin.solid[*i as usize]);
                        }
                    }
                    for (_, shape) in &blended {
                        band.fill::<true>(shape);
                    }
                }
            });
        }
    });
    let mut frame = Frame {
        size,
        bgra,
        camera: view.camera,
        ids,
        depth,
    };
    for (part, matrix) in edges {
        draw_edges(
            &mut frame,
            &eye,
            part,
            &matrix,
            view.shading == Shading::Wire,
        );
    }
    let on: HashSet<u32> = view
        .selected
        .iter()
        .filter_map(|t| scene.item(t))
        .map(|i| i as u32 + 1)
        .collect();
    if !on.is_empty() {
        outline(&mut frame, &on, view.outline);
    }
    for line in &view.lines {
        draw_line(&mut frame, &eye, line);
    }
    frame
}

fn add_part<'a>(
    bin: &mut Bin<'a>,
    eye: &Eye,
    view: &View,
    part: &'a Part,
    matrix: &Matrix,
    id: u32,
) {
    let size = view.size.map(|s| s.max(1));
    let studio = view.light == Light::Studio && !part.sky;
    // Straight to the camera's space.
    let columns = [0, 4, 8].map(|k| {
        let column = [matrix[k], matrix[k + 1], matrix[k + 2]];
        eye.axes.map(|a| dot(a, column))
    });
    let origin = eye.view(position_of(matrix));
    let mirrored = dot(cross(columns[0], columns[1]), columns[2]) > 0.;
    let corners: Vec<Corner> = part
        .vertices
        .iter()
        .map(|v| Corner {
            at: std::array::from_fn(|k| {
                v.position[0] * columns[0][k]
                    + v.position[1] * columns[1][k]
                    + v.position[2] * columns[2][k]
                    + origin[k]
            }),
            of: [
                v.uv[0], v.uv[1], v.color[0], v.color[1], v.color[2], v.color[3],
            ],
        })
        .collect();
    for t in &part.triangles {
        let mut c = t.corners.map(|i| corners[i as usize]);
        if studio || view.light == Light::Unlit {
            let bright = if studio {
                let n = cross(sub(c[1].at, c[0].at), sub(c[2].at, c[0].at));
                let to = dot(n, c[0].at).abs() / (length(n) * length(c[0].at)).max(1e-12);
                0.4 + 0.6 * to
            } else {
                1.
            };
            for c in &mut c {
                c.of[2..5].fill(bright);
            }
        }
        if view.shading == Shading::Xray {
            for c in &mut c {
                c.of[5] *= 0.35;
            }
        }
        if t.front_only {
            let n = cross(sub(c[1].at, c[0].at), sub(c[2].at, c[0].at));
            // The camera's space has forward for its third axis, which mirrors it.
            if (dot(n, c[0].at) < 0.) != mirrored {
                continue;
            }
        }
        let (near, count) = clip(c);
        for i in 1..count.saturating_sub(1) {
            add_shape(
                bin,
                eye,
                size,
                view.shading,
                part,
                [near[0], near[i], near[i + 1]],
                id,
            );
        }
    }
}

/// Cuts off what is behind the camera, which leaves up to four corners.
fn clip(c: [Corner; 3]) -> ([Corner; 4], usize) {
    let mut out = [c[0]; 4];
    let mut count = 0;
    for i in 0..3 {
        let (a, b) = (c[i], c[(i + 1) % 3]);
        if a.at[2] >= NEAR {
            out[count] = a;
            count += 1;
        }
        if (a.at[2] >= NEAR) != (b.at[2] >= NEAR) {
            let t = (NEAR - a.at[2]) / (b.at[2] - a.at[2]);
            out[count] = Corner {
                at: std::array::from_fn(|k| a.at[k] + (b.at[k] - a.at[k]) * t),
                of: std::array::from_fn(|k| a.of[k] + (b.of[k] - a.of[k]) * t),
            };
            count += 1;
        }
    }
    (out, count)
}

fn add_shape<'a>(
    bin: &mut Bin<'a>,
    eye: &Eye,
    size: [usize; 2],
    shading: Shading,
    part: &'a Part,
    c: [Corner; 3],
    id: u32,
) {
    let p = c.map(|c| eye.screen(c.at).map(f64::from));
    let area =
        (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
    let low = |k: usize| p[0][k].min(p[1][k]).min(p[2][k]);
    let high = |k: usize| p[0][k].max(p[1][k]).max(p[2][k]);
    let (top, bottom) = (low(1).max(0.), high(1).min(size[1] as f64));
    // Rows and columns count when their middles are inside.
    if area.abs() < 1e-9
        || (top - 0.5).ceil() >= (bottom - 0.5).ceil()
        || (low(0).max(0.) - 0.5).ceil() >= (high(0).min(size[0] as f64) - 0.5).ceil()
    {
        return;
    }
    let near = c.map(|c| 1. / c.at[2] as f64);
    let plane = |v: [f64; 3]| {
        let (a, b) = (v[1] - v[0], v[2] - v[0]);
        let dx = (a * (p[2][1] - p[0][1]) - b * (p[1][1] - p[0][1])) / area;
        let dy = (b * (p[1][0] - p[0][0]) - a * (p[2][0] - p[0][0])) / area;
        Plane {
            dx: dx as f32,
            dy,
            // Kept exact at the picture's left edge, where rows start.
            c: v[0] - dx * p[0][0] - dy * p[0][1],
        }
    };
    let mut planes = [plane(near); 7];
    for k in 0..6 {
        planes[k + 1] = plane(std::array::from_fn(|i| c[i].of[k] as f64 * near[i]));
    }
    let picture = part
        .picture
        .as_deref()
        .filter(|_| shading != Shading::Solid);
    let detail = picture.map_or(0., |pic| {
        let l = &pic.levels[0];
        let uv = |i: usize| {
            [
                (c[i].of[0] - c[0].of[0]) * l.width as f32,
                (c[i].of[1] - c[0].of[1]) * l.height as f32,
            ]
        };
        let (a, b) = (uv(1), uv(2));
        let pixels = (a[0] * b[1] - a[1] * b[0]).abs();
        let world = length(cross(sub(c[1].at, c[0].at), sub(c[2].at, c[0].at)));
        (pixels / world.max(1e-9)).sqrt() / eye.focal
    });
    let mut points = p;
    points.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let shape = Shape {
        points,
        planes,
        picture,
        detail,
        alpha_test: match shading {
            Shading::Textured => part.alpha_test,
            Shading::Xray => part.alpha_test * 0.35,
            _ => 0.,
        },
        id,
    };
    if (part.blend && shading != Shading::Solid) || shading == Shading::Xray {
        let far = c.iter().map(|c| c.at[2]).sum::<f32>() / 3.;
        bin.blended.push((far, shape));
        return;
    }
    let last = ((bottom - 0.5).ceil() as usize - 1) / BAND;
    for band in &mut bin.bands[top as usize / BAND..=last] {
        band.push(bin.solid.len() as u32);
    }
    bin.solid.push(shape);
}

/// The rows one thread draws.
struct Rows<'a> {
    first: usize,
    width: usize,
    bgra: &'a mut [u8],
    ids: &'a mut [u32],
    depth: &'a mut [f32],
}

impl Rows<'_> {
    fn fill<const BLEND: bool>(&mut self, s: &Shape) {
        let [a, b, c] = s.points;
        let count = self.ids.len() / self.width;
        let row = |y: f64| (y - 0.5).ceil().max(0.) as usize;
        let (from, to) = (row(a[1]).max(self.first), row(c[1]).min(self.first + count));
        // Two triangles with an edge in common cut it alike, as its ends are always taken from the top.
        let cut =
            |p: [f64; 2], q: [f64; 2], y: f64| p[0] + (q[0] - p[0]) * (y - p[1]) / (q[1] - p[1]);
        for y in from..to {
            let middle = y as f64 + 0.5;
            let long = cut(a, c, middle);
            let short = if middle < b[1] {
                cut(a, b, middle)
            } else {
                cut(b, c, middle)
            };
            let column = |x: f64| ((x - 0.5).ceil().max(0.) as usize).min(self.width);
            let (left, right) = (column(long.min(short)), column(long.max(short)));
            if left < right {
                self.span::<BLEND>(s, y, left, right);
            }
        }
    }

    fn span<const BLEND: bool>(&mut self, s: &Shape, y: usize, left: usize, right: usize) {
        let start =
            |p: &Plane| (p.c + p.dy * (y as f64 + 0.5) + p.dx as f64 * (left as f64 + 0.5)) as f32;
        let first: [f32; 7] = std::array::from_fn(|k| start(&s.planes[k]));
        let row = (y - self.first) * self.width;
        let depth = &mut self.depth[row + left..row + right];
        let ids = &mut self.ids[row + left..row + right];
        let bgra = self.bgra[(row + left) * 4..(row + right) * 4]
            .as_chunks_mut::<4>()
            .0;
        for (i, ((depth, id), out)) in depth.iter_mut().zip(ids).zip(bgra).enumerate() {
            let at = |k: usize| first[k] + s.planes[k].dx * i as f32;
            let near = at(0);
            if near <= *depth {
                continue;
            }
            let far = 1. / near;
            let mut color: [f32; 4] = [3, 4, 5, 6].map(|k| at(k) * far);
            if let Some(p) = s.picture {
                let texel = sample(p, at(1) * far, at(2) * far, s.detail * far);
                for k in 0..4 {
                    color[k] *= texel[k];
                }
            } else {
                for c in &mut color {
                    *c *= 255.;
                }
            }
            let alpha = color[3] / 255.;
            if alpha < s.alpha_test {
                continue;
            }
            *id = s.id;
            let [r, g, b, _] = color.map(|c| c.clamp(0., 255.));
            if BLEND {
                let mix =
                    |old: u8, new: f32| (old as f32 + (new - old as f32) * alpha.min(1.)) as u8;
                *out = [mix(out[0], b), mix(out[1], g), mix(out[2], r), 255];
            } else {
                *depth = near;
                *out = [b as u8, g as u8, r as u8, 255];
            }
        }
    }
}

/// The picture's colour at a place, from its size nearest to the screen's, mixed from four pixels.
fn sample(p: &Picture, u: f32, v: f32, pixels: f32) -> [f32; 4] {
    // The exponent of a number is its logarithm, rounded down.
    let level = ((pixels * 1.4).to_bits() >> 23).saturating_sub(127) as usize;
    let l = &p.levels[level.min(p.levels.len() - 1)];
    let axis = |t: f32, size: usize, clamp: bool| {
        let t = t * size as f32 - 0.5;
        let low = t.floor();
        let wrap = |i: i32| {
            if clamp {
                i.clamp(0, size as i32 - 1) as usize
            } else if size.is_power_of_two() {
                i as usize & (size - 1)
            } else {
                i.rem_euclid(size as i32) as usize
            }
        };
        let i = low as i32;
        (wrap(i), wrap(i.wrapping_add(1)), t - low)
    };
    let (x0, x1, fx) = axis(u, l.width, p.clamp[0]);
    let (y0, y1, fy) = axis(v, l.height, p.clamp[1]);
    let at = |x: usize, y: usize| l.rgba[y * l.width + x];
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    std::array::from_fn(|k| {
        let top = a[k] as f32 + (b[k] as f32 - a[k] as f32) * fx;
        let bottom = c[k] as f32 + (d[k] as f32 - c[k] as f32) * fx;
        top + (bottom - top) * fy
    })
}

/// The edges of a part's triangles, each once.
fn draw_edges(f: &mut Frame, eye: &Eye, part: &Part, matrix: &Matrix, on_top: bool) {
    let at: Vec<Vec3> = part
        .vertices
        .iter()
        .map(|v| apply(matrix, v.position))
        .collect();
    let mut done = HashSet::new();
    for t in &part.triangles {
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let (a, b) = (t.corners[a], t.corners[b]);
            if done.insert((a.min(b), a.max(b))) {
                let line = Line {
                    from: at[a as usize],
                    to: at[b as usize],
                    color: [0x9A, 0xB4, 0xCE],
                    width: 1.,
                    on_top,
                };
                draw_line(f, eye, &line);
            }
        }
    }
}

/// Two pixels of `color` round what shows one of `ids`.
fn outline(f: &mut Frame, ids: &HashSet<u32>, [r, g, b]: [u8; 3]) {
    let [w, h] = f.size;
    let on: Vec<bool> = f
        .ids
        .iter()
        .map(|i| *i != NOTHING && ids.contains(i))
        .collect();
    let is = |x: isize, y: isize| {
        x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && on[y as usize * w + x as usize]
    };
    let Some(first) = on.iter().position(|i| *i) else {
        return;
    };
    let last = on.iter().rposition(|i| *i).unwrap_or(first);
    for y in (first / w).saturating_sub(2)..(last / w + 3).min(h) {
        for x in 0..w {
            let (sx, sy) = (x as isize, y as isize);
            if !is(sx, sy)
                && [
                    (-1, 0),
                    (1, 0),
                    (0, -1),
                    (0, 1),
                    (-2, 0),
                    (2, 0),
                    (0, -2),
                    (0, 2),
                ]
                .iter()
                .any(|(dx, dy)| is(sx + dx, sy + dy))
            {
                let at = (y * w + x) * 4;
                f.bgra[at..at + 4].copy_from_slice(&[b, g, r, 255]);
            }
        }
    }
}

fn draw_line(f: &mut Frame, eye: &Eye, line: &Line) {
    let (mut a, mut b) = (eye.view(line.from), eye.view(line.to));
    if a[2] > b[2] {
        (a, b) = (b, a);
    }
    if b[2] <= NEAR {
        return;
    }
    if a[2] < NEAR {
        let t = (NEAR - a[2]) / (b[2] - a[2]);
        a = std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t);
    }
    let (near, far) = (1. / a[2], 1. / b[2]);
    let (p, q) = (eye.screen(a), eye.screen(b));
    // Only what is in the picture is walked along, however long the line is.
    let half = line.width / 2.;
    let (mut from, mut to) = (0f32, 1f32);
    for k in 0..2 {
        let (d, size) = (q[k] - p[k], f.size[k] as f32);
        let (low, high) = (-half - p[k], size + half - p[k]);
        if d == 0. {
            if low > 0. || high < 0. {
                return;
            }
            continue;
        }
        from = from.max((low / d).min(high / d));
        to = to.min((low / d).max(high / d));
    }
    if from >= to {
        return;
    }
    let [r, g, bl] = line.color;
    let long = ((q[0] - p[0]).abs().max((q[1] - p[1]).abs()) * (to - from)).ceil() as usize + 1;
    for i in 0..=long {
        let t = from + (to - from) * i as f32 / long as f32;
        let (x, y) = (p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t);
        let depth = near + (far - near) * t;
        let reach = half.ceil() as i32;
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let (px, py) = ((x as i32 + dx) as f32 + 0.5, (y as i32 + dy) as f32 + 0.5);
                if (px - x).powi(2) + (py - y).powi(2) > half.max(0.71).powi(2) {
                    continue;
                }
                let Some(at) = f.at(px, py) else { continue };
                // A line on a surface wins from it.
                if line.on_top || depth * 1.002 >= f.depth[at] {
                    f.bgra[at * 4..at * 4 + 4].copy_from_slice(&[bl, g, r, 255]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, matrix::compose, zipper::package::Package};

    fn scene(name: &str) -> Scene {
        let dir = Folder::new(name);
        Scene::build(&Package::open(&dir.zdb()).unwrap(), None).unwrap()
    }

    fn view(camera: Camera) -> View {
        View {
            camera,
            size: [320, 200],
            background: [10, 20, 30].into(),
            outline: [255, 128, 0],
            hidden: vec![Layer::Collision],
            ..View::default()
        }
    }

    /// Looks at the crate at (10, 0, 20) from the south.
    fn at_crate() -> Camera {
        Camera {
            eye: [10., 1., 30.],
            yaw: 0.,
            pitch: 0.,
            fov: 60.,
        }
    }

    #[test]
    fn a_pixel_tells_what_and_where_it_shows() {
        let s = scene("pick");
        let v = view(at_crate());
        let f = draw(&s, &v);
        assert_eq!(f.item_at(160., 100.), Some(1));
        let p = f.place_at(160., 100.).unwrap();
        assert!(
            (p[0] - 10.).abs() < 0.1 && (p[2] - 21.).abs() < 0.01,
            "{p:?}"
        );
        let [x, y, far] = v.camera.project([10., 1., 21.], v.size).unwrap();
        assert!((x - 160.).abs() < 0.01 && (y - 100.).abs() < 0.01 && (far - 9.).abs() < 1e-4);
        assert_eq!(f.item_at(160., 2.), None);
        assert_eq!(f.bgra[..4], [30, 20, 10, 255]);
        assert_eq!(f.item_at(-1., 5.), None);
        // Just over the crate's edge it is still found, unless something else is wanted.
        let top = (0..100).find(|y| f.item_at(160., *y as f32) == Some(1));
        let over = top.unwrap() as f32 - 3.;
        assert_ne!(f.item_at(160., over), Some(1));
        assert_eq!(f.item_near(160., over, 4., |i| i == 1), Some(1));
        assert_eq!(f.item_near(160., over, 2., |i| i == 1), None);
        // What is behind the crate is hidden; the crate itself is not.
        assert!(f.hides([10., 1., -20.]) && !f.hides([10., 1., 20.]));
    }

    #[test]
    fn a_blueprint_has_its_grid_behind_what_is_drawn() {
        let s = scene("blueprint");
        let mut v = view(at_crate());
        let plain = draw(&s, &v);
        v.background = Background::Blueprint(1.);
        let f = draw(&s, &v);
        let at = |f: &Frame, x: usize, y: usize| -> [u8; 4] {
            f.bgra[(y * 320 + x) * 4..][..4].try_into().unwrap()
        };
        // Lines every 16 points, stronger ones every 80, on paper that darkens to the edges.
        let (paper, fine, strong) = (at(&f, 8, 8), at(&f, 16, 8), at(&f, 80, 8));
        assert!(
            paper[0] < fine[0] && fine[0] < strong[0],
            "{paper:?} {fine:?} {strong:?}"
        );
        assert!(at(&f, 17, 8)[0].abs_diff(paper[0]) <= 1, "one point wide");
        assert!(at(&f, 168, 8)[0] > paper[0]);
        assert_eq!(f.item_at(160., 2.), None);
        assert_eq!(
            at(&f, 160, 100),
            at(&plain, 160, 100),
            "the crate covers it"
        );
        // The squares keep their size in a finer picture, and in a coarse one.
        for (scale, line) in [(2., 32), (0.5, 8)] {
            v.background = Background::Blueprint(scale);
            let f = draw(&s, &v);
            assert!(at(&f, line, 4)[0] > at(&f, line - 1, 4)[0], "{scale}");
        }
    }

    #[test]
    fn hides_layers_moves_what_is_dragged_and_outlines() {
        let s = scene("view");
        let mut v = view(at_crate());
        v.moved.insert(1, compose([500., 0., 500.], 0., 1.));
        assert_ne!(draw(&s, &v).item_at(160., 100.), Some(1));
        v.moved.clear();
        v.hidden.push(Layer::Props);
        assert_ne!(draw(&s, &v).item_at(160., 100.), Some(1));
        v.hidden.pop();
        v.selected = vec![Target::Instance(1)];
        let f = draw(&s, &v);
        let orange = f
            .bgra
            .chunks(4)
            .filter(|p| *p == [0, 128, 255, 255])
            .count();
        assert!(orange > 50, "{orange}");
    }

    #[test]
    fn draws_with_other_shading_and_light() {
        let s = scene("shading");
        let mut v = view(at_crate());
        let at = |v: &View| {
            let f = draw(&s, v);
            let i = (100 * 320 + 160) * 4;
            (
                [f.bgra[i], f.bgra[i + 1], f.bgra[i + 2]],
                f.item_at(160., 100.),
            )
        };
        let (textured, id) = at(&v);
        v.light = Light::Unlit;
        v.shading = Shading::Solid;
        assert_eq!(at(&v), ([255; 3], id));
        v.light = Light::Studio;
        assert!(at(&v).0[0] > 240);
        v.shading = Shading::Wire;
        assert_eq!(at(&v).1, None);
        v.shading = Shading::Xray;
        v.light = Light::Baked;
        assert_ne!(at(&v).0, textured);
        v.unseen = HashSet::from([1]);
        assert_ne!(at(&v).1, Some(1));
    }

    #[test]
    fn a_plan_has_north_up() {
        let c = Camera::plan([-100., 0., -50.], [100., 30., 150.]);
        let at = |p| {
            c.project(p, [200, 200])
                .map(|[x, y, _]| [x.round(), y.round()])
        };
        assert_eq!(at([-100., 30., -50.]), Some([0., 0.]));
        assert_eq!(at([100., 0., 50.]).unwrap()[1], 100.);
    }

    #[test]
    fn a_surface_has_no_holes_and_is_cut_at_the_camera() {
        let s = scene("holes");
        let mut c = at_crate();
        // Straight down, from right above the floor's middle: only floor, over both its triangles.
        (c.eye, c.pitch) = ([60., 20., 60.], -89.);
        let f = draw(&s, &view(c));
        assert!(f.ids.iter().all(|i| *i != NOTHING));
        // Along the floor, which goes on behind the camera.
        (c.eye, c.pitch) = ([60., 0.5, 60.], 0.);
        let f = draw(&s, &view(c));
        assert_eq!(f.item_at(160., 199.), Some(0));
        assert_eq!(f.item_at(160., 90.), None);
    }

    #[test]
    fn a_front_only_triangle_shows_from_its_front() {
        let mut s = scene("front");
        let mesh = Arc::get_mut(&mut s.items[5].mesh).unwrap();
        let part = &mut mesh.parts[0];
        // Counter-clockwise from the south.
        for (v, p) in part
            .vertices
            .iter_mut()
            .zip([[-9., -9., 0.], [9., -9., 0.], [0., 9., 0.]])
        {
            v.position = p;
        }
        part.triangles.truncate(1);
        part.triangles[0].front_only = true;
        (part.center, part.radius) = ([0.; 3], 20.);
        s.items.swap(0, 5);
        s.items.truncate(1);
        let mut v = view(at_crate());
        // Mirrored left to right it still faces the south.
        for mirror in [1., -1.] {
            let mut m = compose([10., 1., 20.], 0., 1.);
            m[0] = mirror;
            s.items[0].matrix = m;
            for (z, yaw, from_south) in [(30., 0., true), (10., 180., false)] {
                (v.camera.eye[2], v.camera.yaw) = (z, yaw);
                assert_eq!(draw(&s, &v).item_at(160., 100.).is_some(), from_south);
            }
        }
    }

    #[test]
    fn lines_go_behind_unless_on_top() {
        let s = scene("lines");
        let mut v = view(at_crate());
        for on_top in [false, true] {
            v.lines = vec![Line {
                from: [-1000., 1., 0.],
                to: [1000., 1., 0.],
                color: [1, 2, 3],
                width: 2.,
                on_top,
            }];
            let f = draw(&s, &v);
            let at = (100 * 320 + 160) * 4;
            assert_eq!(f.bgra[at..at + 3] == [3, 2, 1], on_top);
            assert_eq!(f.bgra[100 * 320 * 4..][..3], [3, 2, 1]);
        }
    }

    #[test]
    fn frames_a_box_from_any_side() {
        for yaw in [0., 90., 200.] {
            let mut c = Camera { yaw, ..at_crate() };
            c.frame([-5., 0., -5.], [5., 3., 5.]);
            for x in [-5., 5.] {
                for z in [-5., 5.] {
                    let [sx, sy, _] = c.project([x, 1., z], [200, 200]).unwrap();
                    assert!((0. ..200.).contains(&sx) && (0. ..200.).contains(&sy));
                }
            }
        }
    }

    #[test]
    fn a_camera_turns_to_and_round_a_place() {
        let mut c = Camera {
            eye: [3., 8., -4.],
            yaw: 10.,
            pitch: 0.,
            fov: 60.,
        };
        let p = [-20., 1., 6.];
        c.look_at(p);
        let [x, y, far] = c.project(p, [200, 100]).unwrap();
        assert!((x - 100.).abs() < 0.01 && (y - 50.).abs() < 0.01, "{x} {y}");
        let aside = [-18., 3., 6.];
        let before = c.project(aside, [200, 100]).unwrap();
        c.orbit(aside, 40., -20.);
        let after = c.project(aside, [200, 100]).unwrap();
        assert!(before.iter().zip(after).all(|(a, b)| (a - b).abs() < 0.05));
        assert!(far > 0. && c.project(p, [200, 100]).is_some());
    }
}
