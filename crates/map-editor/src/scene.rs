//! A map made ready to draw: every model it places with its textures, and where each stands. Making it again after an
//! edit keeps the models and textures it has.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, OnceLock},
};

use crate::{
    Res,
    guest::Guest,
    matrix::{Matrix, Vec3, apply, compose, scale_of},
    media::card::Icon,
    zipper::{
        collision,
        geo::{self, At, Instance, Kind, is_sky, is_sky_part},
        model::Chunk,
        package::{Model, Package, Role},
        points::{self, Point},
        texture::Texture,
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layer {
    World,
    Props,
    Clutter,
    Sky,
    Points,
    /// What the game treats as solid.
    Collision,
}

impl Layer {
    pub const ALL: [Layer; 6] = [
        Layer::World,
        Layer::Props,
        Layer::Clutter,
        Layer::Sky,
        Layer::Points,
        Layer::Collision,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Layer::World => "World",
            Layer::Props => "Props",
            Layer::Clutter => "Clutter",
            Layer::Sky => "Sky",
            Layer::Points => "Points",
            Layer::Collision => "Collision",
        }
    }

    pub fn of(i: &Instance) -> Self {
        match i.kind {
            Kind::Clutter => Layer::Clutter,
            Kind::Sky => Layer::Sky,
            _ if is_sky(&i.model) => Layer::Sky,
            Kind::Model => Layer::World,
            _ => Layer::Props,
        }
    }
}

/// One size of a texture.
pub struct Level {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<[u8; 4]>,
}

/// A texture at every size, down to one pixel, so that far surfaces do not flicker.
pub struct Picture {
    pub levels: Vec<Level>,
    pub clamp: [bool; 2],
    pub alpha_test: Option<f32>,
    pub blend: bool,
    pub transparent: bool,
}

impl Picture {
    pub fn new(t: Texture) -> Option<Self> {
        let (width, height) = (t.header.width, t.header.height);
        if width == 0 || height == 0 {
            return None;
        }
        let first = Level {
            width,
            height,
            rgba: t.rgba.as_chunks::<4>().0.to_vec(),
        };
        let mut levels = vec![first];
        while let Some(l) = levels.last().filter(|l| l.width > 1 || l.height > 1) {
            levels.push(half(l));
        }
        Some(Self {
            levels,
            clamp: t.header.clamp,
            alpha_test: t.header.alpha_test,
            blend: t.header.blend,
            transparent: t.transparent,
        })
    }
}

impl Picture {
    /// A picture of a texture that is being painted. How it is cut out and blended is seen again once it is kept.
    pub fn plain(width: usize, height: usize, rgba: &[u8]) -> Self {
        let rgba = rgba.as_chunks::<4>().0.to_vec();
        let transparent = rgba.iter().any(|c| c[3] < 250);
        let first = Level {
            width,
            height,
            rgba,
        };
        let mut levels = vec![first];
        while let Some(l) = levels.last().filter(|l| l.width > 1 || l.height > 1) {
            levels.push(half(l));
        }
        Self {
            levels,
            clamp: [false; 2],
            alpha_test: transparent.then_some(0.5),
            blend: false,
            transparent,
        }
    }
}

fn half(l: &Level) -> Level {
    let (width, height) = ((l.width / 2).max(1), (l.height / 2).max(1));
    let mut rgba = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            // Colours count by how much is seen of them, or the ones of clear pixels would show at edges.
            let (mut color, mut weight, mut alpha) = ([0u32; 3], 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let sx = (x * 2 + dx).min(l.width - 1);
                let sy = (y * 2 + dy).min(l.height - 1);
                let p = l.rgba[sy * l.width + sx];
                let w = p[3] as u32 + 1;
                for k in 0..3 {
                    color[k] += p[k] as u32 * w;
                }
                weight += w;
                alpha += p[3] as u32;
            }
            let [r, g, b] = color.map(|c| (c / weight) as u8);
            rgba.push([r, g, b, (alpha / 4) as u8]);
        }
    }
    Level {
        width,
        height,
        rgba,
    }
}

#[derive(Clone, Copy)]
pub struct Vertex {
    pub position: Vec3,
    pub uv: [f32; 2],
    /// 1 is full brightness; it may be more.
    pub color: [f32; 4],
}

#[derive(Clone, Copy)]
pub struct Triangle {
    pub corners: [u16; 3],
    /// Not drawn from behind: another one with the same place shows there.
    pub front_only: bool,
}

/// What is drawn with one texture.
#[derive(Clone)]
pub struct Part {
    pub vertices: Vec<Vertex>,
    pub triangles: Vec<Triangle>,
    pub picture: Option<Arc<Picture>>,
    /// Drawn over what is behind it, after everything solid.
    pub blend: bool,
    pub alpha_test: f32,
    /// Whether it is the map's sky.
    pub sky: bool,
    pub center: Vec3,
    pub radius: f32,
}

impl Part {
    /// Works out again where it is, after its corners moved.
    pub(crate) fn bound(&mut self) {
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        grow(&mut min, &mut max, &self.vertices);
        self.center = std::array::from_fn(|k| (min[k] + max[k]) / 2.);
        self.radius = length(sub(max, self.center));
    }
}

pub struct Mesh {
    pub parts: Vec<Part>,
    pub min: Vec3,
    pub max: Vec3,
}

/// What a thing in the scene is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Target {
    /// By its place in [`Scene::instances`].
    Instance(usize),
    /// By its place in [`Scene::points`].
    Point(usize),
    /// What is solid: nothing to pick.
    Solid,
}

pub struct Item {
    pub mesh: Arc<Mesh>,
    pub matrix: Matrix,
    pub layer: Layer,
    pub target: Target,
}

type Meshes = HashMap<(String, usize), Option<Arc<Mesh>>>;
type Pictures = Mutex<HashMap<(String, Option<String>), Option<Arc<Picture>>>>;

/// Where things are in a scene, made when first asked for.
#[derive(Default)]
struct Index {
    items: OnceLock<HashMap<Target, usize>>,
    instances: OnceLock<HashMap<At, usize>>,
    floors: OnceLock<Floors>,
}

pub struct Scene {
    pub items: Vec<Item>,
    pub instances: Vec<Instance>,
    pub points: Vec<Point>,
    pub min: Vec3,
    pub max: Vec3,
    meshes: Meshes,
    pictures: Arc<Pictures>,
    index: Index,
    /// What it was made from, to see what of it another one can keep.
    package: Arc<Package>,
}

/// Points stand on this when their cell has no floor.
fn floor_of(p: &Point, grid: Option<&points::Grid>) -> f32 {
    p.y.or(grid.map(|g| g.min[1])).unwrap_or(0.)
}

pub fn point_position(p: &Point, grid: Option<&points::Grid>) -> Vec3 {
    [p.x, floor_of(p, grid), p.z]
}

impl Scene {
    pub fn build(p: &Package, before: Option<&Scene>) -> Res<Self> {
        let instances = p.instances()?;
        let (mut meshes, pictures) = before.map(|b| b.kept(p)).unwrap_or_default();
        let models: Vec<Option<&Model>> = instances
            .iter()
            .map(|i| i.resolved.then(|| p.resolve(&i.model)).flatten())
            .collect();
        let key = |m: &Model| (m.archive.clone(), m.index);
        let mut wanted: Vec<&Model> = Vec::new();
        let mut seen = HashSet::new();
        for m in models.iter().flatten() {
            if !meshes.contains_key(&key(m)) && seen.insert(key(m)) {
                wanted.push(m);
            }
        }
        let made = in_parallel(&wanted, |m| {
            let chunks = p.mesh(m).ok()?;
            Some(Arc::new(mesh_of(p, m, chunks, &pictures)))
        });
        meshes.extend(wanted.iter().map(|m| key(m)).zip(made));

        let mut items = Vec::new();
        for (n, (i, m)) in instances.iter().zip(&models).enumerate() {
            if let Some(Some(mesh)) = m.map(|m| &meshes[&key(m)]) {
                items.push(Item {
                    mesh: mesh.clone(),
                    matrix: i.matrix,
                    layer: Layer::of(i),
                    target: Target::Instance(n),
                });
            }
        }
        // The camera starts from what the map's world takes, which the sky is not.
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        for i in items.iter().filter(|i| i.layer == Layer::World) {
            // Something without corners has no size.
            if i.mesh.parts.iter().all(|p| p.sky) {
                continue;
            }
            for corner in 0..8 {
                let end = |k: usize| [i.mesh.min[k], i.mesh.max[k]][corner >> k & 1];
                let at = apply(&i.matrix, [end(0), end(1), end(2)]);
                for k in 0..3 {
                    min[k] = min[k].min(at[k]);
                    max[k] = max[k].max(at[k]);
                }
            }
        }
        if let Some(room) = p.guest.as_ref().and_then(|g| g.room()) {
            (min, max) = room;
        }
        if min[0] > max[0] {
            (min, max) = ([-50.; 3], [50.; 3]);
        }
        let aimaps = p.aimaps().ok().map(|f| &f.data);
        let points = p.points();
        let grid = aimaps.and_then(|d| points::grid(d));
        for (n, point) in points.iter().enumerate() {
            items.push(Item {
                mesh: Arc::new(marker(point)),
                matrix: compose(point_position(point, grid.as_ref()), 0., 1.),
                layer: Layer::Points,
                target: Target::Point(n),
            });
        }
        for mesh in solid(p) {
            items.push(Item {
                mesh: Arc::new(mesh),
                matrix: compose([0.; 3], 0., 1.),
                layer: Layer::Collision,
                target: Target::Solid,
            });
        }
        Ok(Self {
            items,
            instances,
            points,
            min,
            max,
            meshes,
            pictures,
            index: Index::default(),
            package: Arc::new(p.clone()),
        })
    }

    /// What a model draws, whether the map places it or not.
    pub fn mesh(&self, p: &Package, m: &Model) -> Option<Arc<Mesh>> {
        if let Some(known) = self.meshes.get(&(m.archive.clone(), m.index)) {
            return known.clone();
        }
        let chunks = p.mesh(m).ok()?;
        Some(Arc::new(mesh_of(p, m, chunks, &self.pictures)))
    }

    /// Nothing yet, for a package's models to be made for. The textures `before` read are kept.
    pub fn empty(p: &Package, before: Option<&Scene>) -> Self {
        Self {
            items: Vec::new(),
            instances: Vec::new(),
            points: Vec::new(),
            min: [-1.; 3],
            max: [1.; 3],
            meshes: HashMap::new(),
            pictures: before.map(|b| b.kept(p).1).unwrap_or_default(),
            index: Index::default(),
            package: Arc::new(p.clone()),
        }
    }

    /// The same with other things in it.
    pub fn with(&self, items: Vec<Item>) -> Self {
        Self {
            items,
            instances: Vec::new(),
            points: Vec::new(),
            min: self.min,
            max: self.max,
            meshes: HashMap::new(),
            pictures: self.pictures.clone(),
            index: Index::default(),
            package: self.package.clone(),
        }
    }

    /// Batches of a model as they are drawn.
    pub(crate) fn parts(&self, p: &Package, m: &Model, chunks: &[Chunk]) -> Vec<Part> {
        let picture = pictures_of(p, m, &self.pictures);
        chunks
            .iter()
            .zip(front_only(chunks))
            .map(|(c, fronts)| part_of(c, &fronts, c.texture.as_deref().and_then(&picture), false))
            .collect()
    }

    /// A model by itself.
    pub fn of_model(p: &Package, m: &Model) -> Res<Self> {
        let pictures = Arc::<Pictures>::default();
        let mesh = Arc::new(mesh_of(p, m, p.mesh(m)?, &pictures));
        let (min, max) = (mesh.min, mesh.max);
        Ok(Self {
            items: vec![Item {
                mesh,
                matrix: compose([0.; 3], 0., 1.),
                layer: Layer::Props,
                target: Target::Instance(0),
            }],
            instances: Vec::new(),
            points: Vec::new(),
            min,
            max,
            meshes: HashMap::new(),
            pictures,
            index: Index::default(),
            package: Arc::new(p.clone()),
        })
    }

    /// The models and textures that are the same in a package that was edited since.
    fn kept(&self, p: &Package) -> (Meshes, Arc<Pictures>) {
        let old = &self.package;
        let same = |name: &str| {
            let (a, b) = (old.file(name), p.file(name));
            a.is_ok_and(|a| b.is_ok_and(|b| Arc::ptr_eq(&a.data, &b.data)))
        };
        if let (Some(old), Some(new)) = (&old.guest, &p.guest) {
            let mut meshes = self.meshes.clone();
            let same = old.texture_stamp() == new.texture_stamp();
            let stamp = |g: &Arc<dyn Guest>, k: &(String, usize)| g.stamp((&k.0, k.1));
            meshes.retain(|k, _| same && stamp(old, k) == stamp(new, k));
            let pictures = same.then(|| self.pictures.clone());
            return (meshes, pictures.unwrap_or_default());
        }
        let mut meshes = self.meshes.clone();
        meshes.retain(|(archive, i), _| {
            let node = |p: &Package| {
                let z = p.file(archive).ok()?.zed().ok()?;
                z.nodes.get(*i).map(|n| (n.name.clone(), n.data.clone()))
            };
            same(archive) || node(old) == node(p)
        });
        let textures = |p: &Package| -> Vec<Arc<[u8]>> {
            let files = p.files().iter();
            let own = files.filter(|f| matches!(f.role, Role::Textures | Role::Palettes));
            own.map(|f| f.data.clone()).collect()
        };
        let (a, b) = (textures(old), textures(p));
        if a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| Arc::ptr_eq(a, b)) {
            return (meshes, self.pictures.clone());
        }
        let mut pictures = self.pictures.lock().unwrap().clone();
        let mut gone = HashSet::new();
        pictures.retain(|(name, space), picture| {
            let data = |p: &Package| {
                let (d, f) = p.texture_data(name, space.as_deref())?;
                Some((d.to_vec(), p.colors_of(d, f)))
            };
            let keep = data(old) == data(p);
            if let (false, Some(picture)) = (keep, picture) {
                gone.insert(Arc::as_ptr(picture));
            }
            keep
        });
        meshes.retain(|_, m| {
            let parts = m.iter().flat_map(|m| &m.parts);
            !parts.into_iter().any(|p| match &p.picture {
                Some(picture) => gone.contains(&Arc::as_ptr(picture)),
                // One that was missing may be there now.
                None => true,
            })
        });
        (meshes, Arc::new(Mutex::new(pictures)))
    }

    /// A memory card icon.
    pub fn of_icon(icon: &Icon) -> Self {
        // As many whole triangles as a part has places for.
        const MOST: usize = 65535;
        let picture = icon.texture.as_ref();
        let picture = picture.map(|p| Arc::new(Picture::plain(p.width, p.height, &p.rgba)));
        let all: Vec<usize> = (0..icon.positions.len()).collect();
        let vertex = |&i: &usize| {
            let [r, g, b, _] = icon.colors[i].map(|c| f32::from(c) / 128.);
            let light = part_light(icon.normals[i])[0];
            Vertex {
                position: icon.positions[i],
                uv: icon.uvs[i],
                color: [r * light, g * light, b * light, 1.],
            }
        };
        let part = |some: &[usize]| {
            let mut part = Part {
                vertices: some.iter().map(vertex).collect(),
                triangles: (0..some.len() / 3)
                    .map(|t| Triangle {
                        corners: [0, 1, 2].map(|k| (t * 3 + k) as u16),
                        front_only: false,
                    })
                    .collect(),
                alpha_test: if picture.is_some() { 0.5 } else { 0. },
                picture: picture.clone(),
                blend: false,
                sky: false,
                center: [0.; 3],
                radius: 0.,
            };
            part.bound();
            part
        };
        let mesh = mesh_from(all.chunks(MOST).map(part).collect());
        let (min, max) = (mesh.min, mesh.max);
        Self {
            items: vec![Item {
                mesh: Arc::new(mesh),
                matrix: compose([0.; 3], 0., 1.),
                layer: Layer::Props,
                target: Target::Instance(0),
            }],
            instances: Vec::new(),
            points: Vec::new(),
            min,
            max,
            meshes: HashMap::new(),
            pictures: Arc::default(),
            index: Index::default(),
            package: Arc::new(Package::empty()),
        }
    }

    /// A model's batches, each an item of its own. `instead` is a picture for a texture that is being painted.
    pub fn of_chunks(
        p: &Package,
        m: &Model,
        chunks: &[Chunk],
        before: Option<&Scene>,
        instead: Option<(&str, &Arc<Picture>)>,
    ) -> Self {
        let pictures = before.map(|b| b.kept(p).1).unwrap_or_default();
        let picture = pictures_of(p, m, &pictures);
        let fronts = front_only(chunks);
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut items = Vec::new();
        for (i, (c, fronts)) in chunks.iter().zip(fronts).enumerate() {
            let own = c.texture.as_deref().and_then(|t| match instead {
                Some((name, picture)) if name.eq_ignore_ascii_case(t) => Some(picture.clone()),
                _ => picture(t),
            });
            let mesh = mesh_from(vec![part_of(c, &fronts, own, false)]);
            if !c.positions.is_empty() {
                for k in 0..3 {
                    min[k] = min[k].min(mesh.min[k]);
                    max[k] = max[k].max(mesh.max[k]);
                }
            }
            items.push(Item {
                mesh: Arc::new(mesh),
                matrix: compose([0.; 3], 0., 1.),
                layer: Layer::Props,
                target: Target::Instance(i),
            });
        }
        if min[0] > max[0] {
            (min, max) = ([-1.; 3], [1.; 3]);
        }
        Self {
            items,
            instances: Vec::new(),
            points: Vec::new(),
            min,
            max,
            meshes: HashMap::new(),
            pictures: pictures.clone(),
            index: Index::default(),
            package: Arc::new(p.clone()),
        }
    }

    pub fn item(&self, target: &Target) -> Option<usize> {
        let all = self.index.items.get_or_init(|| {
            // Of several the first, which is put in last.
            let all = self.items.iter().enumerate().rev();
            all.map(|(n, i)| (i.target, n)).collect()
        });
        all.get(target).copied()
    }

    /// The instance that edits call so.
    pub fn instance(&self, at: At) -> Option<usize> {
        let all = self.index.instances.get_or_init(|| {
            let all = self.instances.iter().enumerate().rev();
            all.map(|(n, i)| (i.at, n)).collect()
        });
        all.get(&at).copied()
    }
}

/// Where something is met going down.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Ground {
    pub y: f32,
    /// Up, 1 long.
    pub normal: Vec3,
    pub item: usize,
}

impl Scene {
    /// The first surface of the world and the props under a place, without the items in `skip`.
    pub fn ground(&self, at: Vec3, skip: &HashSet<usize>) -> Option<Ground> {
        let floors = self.index.floors.get_or_init(|| Floors::of(self));
        let near = floors.near.get(&square([at[0], at[2]]));
        let mut best: Option<(Ground, [u32; 3])> = None;
        for of in near.into_iter().flatten().chain(&floors.wide) {
            let [n_item, part, t] = of.map(|v| v as usize);
            if skip.contains(&n_item) {
                continue;
            }
            let item = &self.items[n_item];
            let part = &item.mesh.parts[part];
            let place = |i: u16| apply(&item.matrix, part.vertices[i as usize].position);
            let [a, b, c] = part.triangles[t].corners.map(place);
            let Some(y) = height_on([a, b, c], at[0], at[2]) else {
                continue;
            };
            // Of two as high, the first.
            let is_better = |(g, o): &(Ground, [u32; 3])| y > g.y || (y == g.y && of < o);
            if y > at[1] || !best.as_ref().is_none_or(is_better) {
                continue;
            }
            let n = cross(sub(b, a), sub(c, a));
            let long = length(n).copysign(n[1]);
            let normal = n.map(|v| v / long);
            let item = n_item;
            best = Some((Ground { y, normal, item }, *of));
        }
        best.map(|b| b.0)
    }

    /// The same without the index.
    #[cfg(test)]
    pub fn ground_of_all(&self, at: Vec3, skip: &HashSet<usize>) -> Option<Ground> {
        let mut best: Option<Ground> = None;
        for (n_item, item) in self.items.iter().enumerate() {
            if !matches!(item.layer, Layer::World | Layer::Props) || skip.contains(&n_item) {
                continue;
            }
            for part in item.mesh.parts.iter().filter(|p| !p.sky) {
                let c = apply(&item.matrix, part.center);
                let r = part.radius * largest_scale(&item.matrix);
                if (c[0] - at[0]).hypot(c[2] - at[2]) > r || c[1] - r > at[1] {
                    continue;
                }
                let place = |i: u16| apply(&item.matrix, part.vertices[i as usize].position);
                for t in &part.triangles {
                    let [a, b, c] = t.corners.map(place);
                    let Some(y) = height_on([a, b, c], at[0], at[2]) else {
                        continue;
                    };
                    if y > at[1] || best.is_some_and(|b| b.y >= y) {
                        continue;
                    }
                    let n = cross(sub(b, a), sub(c, a));
                    let long = length(n).copysign(n[1]);
                    best = Some(Ground {
                        y,
                        normal: n.map(|v| v / long),
                        item: n_item,
                    });
                }
            }
        }
        best
    }
}

/// How wide the squares of [`Floors`] are.
const SQUARE: f32 = 32.;
/// A triangle over more squares than this is looked at everywhere.
const WIDE: i64 = 64;

/// What there is to stand on, by where it is: the place of the item, the part in it and the triangle in that.
#[derive(Default)]
struct Floors {
    near: HashMap<[i32; 2], Vec<[u32; 3]>>,
    wide: Vec<[u32; 3]>,
}

fn square(at: [f32; 2]) -> [i32; 2] {
    at.map(|v| (v / SQUARE).floor() as i32)
}

impl Floors {
    fn of(scene: &Scene) -> Self {
        let mut out = Self::default();
        let all = scene.items.iter().enumerate();
        for (n, item) in all.filter(|i| matches!(i.1.layer, Layer::World | Layer::Props)) {
            let parts = item.mesh.parts.iter().enumerate();
            for (p, part) in parts.filter(|p| !p.1.sky) {
                let places = part
                    .vertices
                    .iter()
                    .map(|v| apply(&item.matrix, v.position));
                let places: Vec<Vec3> = places.collect();
                for (t, triangle) in part.triangles.iter().enumerate() {
                    let c = triangle.corners.map(|i| places[i as usize]);
                    let end = |f: fn(f32, f32) -> f32| {
                        square([0, 2].map(|k| f(f(c[0][k], c[1][k]), c[2][k])))
                    };
                    let (low, high) = (end(f32::min), end(f32::max));
                    let of = [n, p, t].map(|v| v as u32);
                    let count = |k: usize| i64::from(high[k]) - i64::from(low[k]) + 1;
                    if count(0).saturating_mul(count(1)) > WIDE {
                        out.wide.push(of);
                        continue;
                    }
                    for x in low[0]..=high[0] {
                        for z in low[1]..=high[1] {
                            out.near.entry([x, z]).or_default().push(of);
                        }
                    }
                }
            }
        }
        out
    }
}

/// How high a triangle is over a place; none beside it, or when it stands upright.
fn height_on([a, b, c]: [Vec3; 3], x: f32, z: f32) -> Option<f32> {
    let side = |p: Vec3, q: Vec3| (q[0] - p[0]) * (z - p[2]) - (q[2] - p[2]) * (x - p[0]);
    let (u, v, w) = (side(b, c), side(c, a), side(a, b));
    let area = u + v + w;
    let inside = (u >= 0. && v >= 0. && w >= 0.) || (u <= 0. && v <= 0. && w <= 0.);
    (inside && area.abs() > 1e-6).then(|| (u * a[1] + v * b[1] + w * c[1]) / area)
}

pub fn largest_scale(m: &Matrix) -> f32 {
    [0, 4, 8]
        .map(|k| length([m[k], m[k + 1], m[k + 2]]))
        .into_iter()
        .fold(scale_of(m), f32::max)
}

/// What the game treats as solid, a little off the surfaces it is on: floors green, walls orange.
fn solid(p: &Package) -> Vec<Mesh> {
    let Some(z) = p.map_file().ok().and_then(|f| f.zed().ok()) else {
        return Vec::new();
    };
    let faces = collision::world_faces(&geo::Scene::new(z));
    let empty = || Part {
        vertices: Vec::new(),
        triangles: Vec::new(),
        picture: None,
        blend: true,
        alpha_test: 0.,
        sky: false,
        center: [0.; 3],
        radius: 0.,
    };
    // Shared out by place, so that what is not in sight is passed over.
    let mut parts: HashMap<[i32; 2], Vec<Part>> = HashMap::new();
    for (_, f) in faces {
        let Some(first) = f.points.first() else {
            continue;
        };
        let n = f.normal();
        let n = n.map(|v| v / length(n).max(1e-12));
        let [r, g, b] = if f.is_up() {
            [0.2, 0.8, 0.35]
        } else {
            [1., 0.55, 0.15]
        };
        let list = parts
            .entry([first[0], first[2]].map(|v| (v / 256.).floor() as i32))
            .or_default();
        if list
            .last()
            .is_none_or(|p| p.vertices.len() + f.points.len() > 60_000)
        {
            list.push(empty());
        }
        let Some(part) = list.last_mut() else {
            continue;
        };
        let at = part.vertices.len() as u16;
        part.vertices.extend(f.points.iter().map(|p| Vertex {
            position: std::array::from_fn(|k| p[k] + n[k] * 0.08),
            uv: [0.; 2],
            color: [r, g, b, 0.45],
        }));
        for i in 1..f.points.len().saturating_sub(1) as u16 {
            part.triangles.push(Triangle {
                corners: [at, at + i, at + i + 1],
                front_only: false,
            });
        }
    }
    let mut meshes = Vec::new();
    for mut part in parts.into_values().flatten() {
        let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
        grow(&mut min, &mut max, &part.vertices);
        part.center = std::array::from_fn(|k| (min[k] + max[k]) / 2.);
        part.radius = length(sub(max, part.center));
        meshes.push(mesh_from(vec![part]));
    }
    meshes
}

/// `f` of each, on every processor; the answers in order.
pub(crate) fn in_parallel<T: Sync, R: Send>(list: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = Mutex::new(list.iter().enumerate());
    let done = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads().min(list.len()) {
            s.spawn(|| {
                loop {
                    let Some((at, item)) = next.lock().unwrap().next() else {
                        break;
                    };
                    let r = f(item);
                    done.lock().unwrap().push((at, r));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, r)| r).collect()
}

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// The pictures of a model's textures, made once.
fn pictures_of<'a>(
    p: &'a Package,
    m: &Model,
    pictures: &'a Pictures,
) -> impl Fn(&str) -> Option<Arc<Picture>> + 'a {
    let space = p.texture_namespace(&m.namespace).map(str::to_owned);
    move |name| {
        let key = (name.to_owned(), space.clone());
        if let Some(known) = pictures.lock().unwrap().get(&key) {
            return known.clone();
        }
        let made = p
            .texture(name, space.as_deref())
            .ok()
            .and_then(|(t, _)| Picture::new(t))
            .map(Arc::new);
        pictures.lock().unwrap().insert(key, made.clone());
        made
    }
}

fn mesh_of(p: &Package, m: &Model, chunks: Vec<Chunk>, pictures: &Pictures) -> Mesh {
    let fronts = front_only(&chunks);
    let picture = pictures_of(p, m, pictures);
    let parts = chunks
        .iter()
        .zip(fronts)
        .filter(|(c, _)| !c.triangles.is_empty())
        .map(|(c, fronts)| {
            let picture = c.texture.as_deref().and_then(&picture);
            let sky = is_sky_part(c.node.as_deref().unwrap_or_default())
                || is_sky_part(c.texture.as_deref().unwrap_or_default());
            part_of(c, &fronts, picture, sky)
        })
        .collect();
    mesh_from(parts)
}

pub(crate) fn mesh_from(parts: Vec<Part>) -> Mesh {
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in parts.iter().filter(|p| !p.sky) {
        grow(&mut min, &mut max, &p.vertices);
    }
    if min[0] > max[0] {
        (min, max) = ([0.; 3], [0.; 3]);
    }
    Mesh { parts, min, max }
}

fn grow(min: &mut Vec3, max: &mut Vec3, vertices: &[Vertex]) {
    for v in vertices {
        for k in 0..3 {
            min[k] = min[k].min(v.position[k]);
            max[k] = max[k].max(v.position[k]);
        }
    }
}

/// The light on what has no colours of its own, by the way it faces.
pub(crate) fn part_light([x, y, z]: Vec3) -> [f32; 4] {
    let light = (0.7 + 0.25 * y + 0.1 * x + 0.05 * z).clamp(0.4, 1.);
    [light, light, light, 1.]
}

fn part_of(c: &Chunk, fronts: &[bool], picture: Option<Arc<Picture>>, sky: bool) -> Part {
    let color = |i: usize| match &c.colors {
        Some(colors) => {
            let [r, g, b, a] = colors[i].map(|v| v as f32 / 128.);
            [r, g, b, a.min(1.)]
        }
        // Without colours of its own it is lit from above.
        None => part_light(c.normals[i]),
    };
    let vertices: Vec<Vertex> = (0..c.positions.len())
        .map(|i| Vertex {
            position: c.positions[i],
            // Pictures have their first row at the top, the game's V goes up.
            uv: [c.uvs[i][0], 1. - c.uvs[i][1]],
            color: color(i),
        })
        .collect();
    let see_through = picture.as_ref().is_some_and(|p| p.transparent)
        || vertices.iter().any(|v| v.color[3] < 0.99);
    let blend = see_through && c.blend.unwrap_or(picture.as_ref().is_some_and(|p| p.blend));
    let test = picture
        .as_ref()
        .filter(|p| p.transparent)
        .and_then(|p| p.alpha_test);
    let mut part = Part {
        triangles: c
            .triangles
            .iter()
            .zip(fronts)
            .map(|(t, front)| Triangle {
                corners: *t,
                front_only: *front,
            })
            .collect(),
        vertices,
        picture,
        blend,
        alpha_test: test.unwrap_or(0.).max(if blend { 0.02 } else { 0. }),
        sky,
        center: [0.; 3],
        radius: 0.,
    };
    part.bound();
    part
}

/// Some props have two skins at the same place, one for each side, with their own light. Drawn from both sides, the
/// back of one would fight with the front of the other. The two may be cut in triangles differently, so a triangle
/// counts as having another behind it when faces turned against it meet all its corners and one covers its middle.
fn front_only(chunks: &[Chunk]) -> Vec<Vec<bool>> {
    struct Face {
        corners: [Vec3; 3],
        normal: Vec3,
    }
    type Corner<'a> = (&'a str, &'a str, &'a str, [u32; 3]);
    let mut faces: Vec<Face> = Vec::new();
    let mut around: HashMap<Corner, Vec<usize>> = HashMap::new();
    let mut corners: Vec<[Corner; 3]> = Vec::new();
    for c in chunks {
        for t in &c.triangles {
            let at = t.map(|i| c.positions[i as usize]);
            let keys = at.map(|p| {
                (
                    c.node.as_deref().unwrap_or_default(),
                    c.visual.as_str(),
                    c.texture.as_deref().unwrap_or_default(),
                    p.map(|v| (v + 0.).to_bits()),
                )
            });
            for k in keys {
                around.entry(k).or_default().push(faces.len());
            }
            corners.push(keys);
            let n = cross(sub(at[1], at[0]), sub(at[2], at[0]));
            let len = length(n).max(f32::MIN_POSITIVE);
            faces.push(Face {
                corners: at,
                normal: n.map(|v| v / len),
            });
        }
    }
    let covered = |i: usize| {
        let f = &faces[i];
        let middle: Vec3 =
            std::array::from_fn(|k| f.corners.iter().map(|c| c[k]).sum::<f32>() / 3.);
        let against = |o: &&usize| dot(f.normal, faces[**o].normal) < -0.995;
        corners[i]
            .iter()
            .all(|k| around[k].iter().any(|o| against(&o)))
            && corners[i].iter().any(|k| {
                around[k]
                    .iter()
                    .filter(against)
                    .any(|o| holds(&faces[*o].corners, middle))
            })
    };
    let mut next = 0..faces.len();
    chunks
        .iter()
        .map(|c| next.by_ref().take(c.triangles.len()).map(covered).collect())
        .collect()
}

/// Whether a triangle covers a point, seen along its normal.
fn holds(t: &[Vec3; 3], p: Vec3) -> bool {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    (0..3).all(|i| dot(cross(sub(t[(i + 1) % 3], t[i]), sub(p, t[i])), n) >= 0.)
}

/// How tall the pin of a point is.
pub const PIN: f32 = 4.;

/// A pin that stands at a point, in the colour the point has on the radar.
fn marker(point: &Point) -> Mesh {
    let color = crate::radar::color_of(point);
    let [r, g, b] = [16, 8, 0].map(|k| (color >> k & 255) as f32 / 255.);
    let tops = [
        [0., PIN, 0.],
        [1., 3., 0.],
        [0., 3., 1.],
        [-1., 3., 0.],
        [0., 3., -1.],
        [0., 0., 0.],
    ];
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for side in 0..4 {
        for tip in [0, 5] {
            let light = [1., 0.8, 0.65, 0.85][side] * if tip == 0 { 1. } else { 0.75 };
            let first = vertices.len() as u16;
            for i in [tip, 1 + side, 1 + (side + 1) % 4] {
                vertices.push(Vertex {
                    position: tops[i],
                    uv: [0.; 2],
                    color: [r * light, g * light, b * light, 1.],
                });
            }
            triangles.push(Triangle {
                corners: [first, first + 1, first + 2],
                front_only: false,
            });
        }
    }
    mesh_from(vec![Part {
        vertices,
        triangles,
        picture: None,
        blend: false,
        alpha_test: 0.,
        sky: false,
        center: [0., 2., 0.],
        radius: 2.5,
    }])
}

pub fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn length(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Folder;

    #[test]
    fn keeps_models_and_pictures_after_an_edit() {
        let dir = Folder::new("scene-build");
        let p = Package::open(&dir.zdb()).unwrap();
        let a = Scene::build(&p, None).unwrap();
        let layers: Vec<_> = a.items.iter().map(|i| i.layer).collect();
        use Layer::*;
        assert_eq!(
            layers,
            [
                World, Props, Props, Clutter, Clutter, Points, Points, Collision
            ]
        );
        assert_eq!((a.min[0], a.max[0]), (-100., 100.));
        assert!(a.items[0].mesh.parts[0].picture.is_some());
        let b = Scene::build(&p, Some(&a)).unwrap();
        assert!(Arc::ptr_eq(&a.items[1].mesh, &b.items[1].mesh));
        assert!(Arc::ptr_eq(&a.items[1].mesh, &a.items[2].mesh));
    }

    #[test]
    fn finds_faces_with_another_behind_them() {
        let square = |cut: [[u16; 3]; 2]| Chunk {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
            triangles: cut.to_vec(),
            ..Chunk::default()
        };
        let front = square([[0, 1, 2], [0, 2, 3]]);
        // The other side, cut along the other diagonal.
        let back = square([[1, 0, 3], [1, 3, 2]]);
        assert_eq!(front_only(&[front.clone(), back]), [[true; 2], [true; 2]]);
        assert_eq!(front_only(&[front]), [[false; 2]]);
    }

    #[test]
    fn an_icon_is_drawn() {
        let icon = Icon::parse(&crate::media::card::sample::icon(true)).unwrap();
        let s = Scene::of_icon(&icon);
        assert_eq!((s.min, s.max), ([0.; 3], [1., 1., 0.]));
        assert_eq!(s.items[0].mesh.parts[0].triangles.len(), 1);
        assert!(s.items[0].mesh.parts[0].picture.is_some());
    }

    #[test]
    fn smaller_pictures_ignore_the_colour_of_clear_pixels() {
        let l = Level {
            width: 2,
            height: 2,
            rgba: vec![
                [200, 0, 0, 255],
                [0, 255, 0, 0],
                [0, 255, 0, 0],
                [200, 0, 0, 255],
            ],
        };
        let h = half(&l);
        assert!(h.rgba[0][0] > 195 && h.rgba[0][1] < 3 && h.rgba[0][3] == 127);
    }
}
