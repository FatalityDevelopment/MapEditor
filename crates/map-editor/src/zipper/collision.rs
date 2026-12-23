//! What is solid: the convex faces of a scene node's `di` region. A model's definition has them in its own space and
//! every placed copy of the model carries them again; the world's own nodes hold the ground and the walls.

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{f32, put_f32, put_u32, u16, u32},
    matrix::{IDENTITY, Matrix, Vec3, apply, inverse, position_of},
    scene::{cross, dot, length, sub},
};

use super::{
    edits::Changed,
    geo::{self, At, Kind, Scene},
    model::Chunk,
    package::{Model, ModelKind, Package, Role},
    points,
    zed::{Tree, Zed, splice},
};

/// What a face is made of and how it stops things. Only the material is understood; the rest is kept as it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Profile {
    pub material: u32,
    prefix: u32,
    flags: [u8; 3],
}

impl Profile {
    /// Deck plating is 3, the most used.
    pub fn new(material: u32) -> Self {
        Self {
            material,
            prefix: 0,
            flags: [0x64, 0, 0x44],
        }
    }

    fn read(params: &[u8]) -> Option<Self> {
        Some(Self {
            material: u32(params, 4).ok()?,
            prefix: u32(params, 0).ok()?,
            flags: params.get(9..12)?.try_into().ok()?,
        })
    }
}

/// A polygon, its corners the other way round from a clock's hands as seen from outside.
#[derive(Clone, PartialEq, Debug)]
pub struct Face {
    pub points: Vec<Vec3>,
    pub profile: Profile,
}

impl Face {
    /// Outward, by Newell's method; zeros for a face without an area.
    pub fn normal(&self) -> Vec3 {
        let mut n = [0f64; 3];
        for (i, a) in self.points.iter().enumerate() {
            let b = self.points[(i + 1) % self.points.len()];
            for (k, n) in n.iter_mut().enumerate() {
                let (u, v) = ((k + 1) % 3, (k + 2) % 3);
                *n += (a[u] - b[u]) as f64 * (a[v] + b[v]) as f64;
            }
        }
        let len = n.iter().map(|v| v * v).sum::<f64>().sqrt();
        n.map(|v| if len > 0. { (v / len) as f32 } else { 0. })
    }

    /// Whether it can be stood on.
    pub fn is_up(&self) -> bool {
        self.normal()[1] > 0.01
    }

    fn params(&self) -> Vec<u8> {
        let mut p = vec![0; 12];
        put_u32(&mut p, 0, self.profile.prefix);
        put_u32(&mut p, 4, self.profile.material);
        p[8] = (self.points.len() * 4 + 2 + self.is_up() as usize) as u8;
        p[9..].copy_from_slice(&self.profile.flags);
        p
    }

    pub fn moved(&self, m: &Matrix) -> Self {
        Self {
            points: self.points.iter().map(|p| apply(m, *p)).collect(),
            profile: self.profile,
        }
    }

    fn is_in(&self, [x0, z0, x1, z1]: [f32; 4]) -> bool {
        let middle = |k: usize| {
            self.points.iter().map(|p| p[k]).sum::<f32>() / self.points.len().max(1) as f32
        };
        (x0..=x1).contains(&middle(0)) && (z0..=z1).contains(&middle(2))
    }
}

fn corners(points: &[Vec3]) -> Vec<u8> {
    let mut d = vec![0; points.len() * 16];
    for (i, p) in points.iter().enumerate() {
        for (k, v) in p.iter().enumerate() {
            put_f32(&mut d, i * 16 + k * 4, *v);
        }
    }
    d
}

fn leaf(name: &str, data: Vec<u8>) -> Tree {
    Tree {
        name: name.into(),
        data,
        children: Vec::new(),
    }
}

fn group(name: &str, children: Vec<Tree>) -> Tree {
    Tree {
        name: name.into(),
        data: Vec::new(),
        children,
    }
}

fn polygon(params: Vec<u8>, points: &[Vec3]) -> Tree {
    group(
        "di",
        vec![leaf("params", params), leaf("points", corners(points))],
    )
}

/// The records of a node's faces, each with the face's own record.
pub fn faces(s: &Scene, node: usize) -> Vec<(usize, Face)> {
    let Some(region) = s.z.child(node, "di") else {
        return Vec::new();
    };
    s.z.children(region)
        .into_iter()
        .filter(|f| s.node(*f).name == "di")
        .filter_map(|f| {
            let points = s.part(f, "points").filter(|d| d.len() >= 48)?;
            let points = (0..points.len() / 16)
                .map(|i| [0, 4, 8].map(|k| f32(points, i * 16 + k).unwrap_or(0.)));
            Some((
                f,
                Face {
                    points: points.collect(),
                    profile: Profile::read(s.part(f, "params")?)?,
                },
            ))
        })
        .collect()
}

/// Everything solid on the map in the world's space, each face with the node that has it.
pub fn world_faces(s: &Scene) -> Vec<(usize, Face)> {
    fn visit(s: &Scene, i: usize, out: &mut Vec<(usize, Face)>) {
        if s.is_node(i) && s.z.child(i, "di").is_some() {
            let m = s.matrix(i);
            out.extend(faces(s, i).into_iter().map(|(_, f)| (i, f.moved(&m))));
        }
        for c in s.z.children(i) {
            if s.node(c).name != "di" {
                visit(s, c, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(w) = s.world() {
        visit(s, w, &mut out);
    }
    out
}

/// A box, without its underside unless `bottom`: nothing reaches it from below.
pub fn cuboid(min: Vec3, max: Vec3, profile: Profile, bottom: bool) -> Res<Vec<Face>> {
    if (0..3).any(|i| max[i] <= min[i]) {
        return Err("A box's \"min\" is less than its \"max\" in all three directions.".into());
    }
    let ([x0, y0, z0], [x1, y1, z1]) = (min, max);
    let sides = [
        [[x0, y1, z1], [x1, y1, z1], [x1, y1, z0], [x0, y1, z0]],
        [[x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [x0, y0, z0]],
        [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
        [[x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]],
        [[x1, y0, z1], [x1, y1, z1], [x0, y1, z1], [x0, y0, z1]],
        [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
    ];
    Ok(sides[..5 + bottom as usize]
        .iter()
        .map(|s| Face {
            points: s.to_vec(),
            profile,
        })
        .collect())
}

/// A face for every triangle that has an area.
pub fn of_mesh(mesh: &[Chunk], profile: Profile) -> Vec<Face> {
    mesh.iter()
        .flat_map(|c| {
            c.triangles
                .iter()
                .map(move |t| t.map(|v| c.positions[v as usize]))
        })
        .filter(|[a, b, c]| length(cross(sub(*b, *a), sub(*c, *a))) / 2. > 1e-4)
        .map(|t| Face {
            points: t.to_vec(),
            profile,
        })
        .collect()
}

/// The room a mesh takes. A drawing hidden by making it one point does not count.
pub fn bounds_of(mesh: &[Chunk]) -> Option<[Vec3; 2]> {
    let shown = mesh
        .iter()
        .filter(|c| c.positions.iter().any(|p| *p != c.positions[0]));
    let mut b = [[f32::MAX; 3], [f32::MIN; 3]];
    for p in shown.flat_map(|c| &c.positions) {
        for k in 0..3 {
            b[0][k] = b[0][k].min(p[k]);
            b[1][k] = b[1][k].max(p[k]);
        }
    }
    (b[0][0] <= b[1][0]).then_some(b)
}

pub fn of_model(p: &Package, model: &Model) -> Res<Vec<Face>> {
    let Some((f, node)) = p.definition(model) else {
        return Ok(Vec::new());
    };
    let s = Scene::new(f.zed()?);
    Ok(faces(&s, node).into_iter().map(|(_, f)| f).collect())
}

fn replace(z: &mut Zed, node: usize, region: Option<&Tree>) {
    while let Some(c) = z.child(node, "di") {
        z.remove(c);
    }
    if let Some(r) = region {
        z.append(node, r);
    }
}

/// Nodes by their scene's file.
pub type Uses = Vec<(String, Vec<usize>)>;

/// The nodes of every scene that place a model, with its definition; and how many place it.
pub fn uses_of(p: &Package, model: &Model) -> Res<(Uses, usize)> {
    let own = p.definition(model).map(|(f, n)| (f.name.clone(), n));
    let (mut out, mut placed) = (Vec::new(), 0);
    for f in p.files().iter().filter(|f| f.role == Role::Scene) {
        let s = Scene::new(f.zed()?);
        let mut nodes: Vec<usize> = (0..s.z.nodes.len())
            .filter(|i| s.is_node(*i))
            .filter(|i| {
                let name = s.reference(*i);
                !name.is_empty()
                    && p.resolve(&name)
                        .is_some_and(|m| m.archive == model.archive && m.name == model.name)
            })
            .collect();
        placed += nodes.len();
        nodes.extend(
            own.iter()
                .filter(|(file, _)| *file == f.name)
                .map(|(_, n)| *n),
        );
        nodes.sort_unstable();
        nodes.dedup();
        if !nodes.is_empty() {
            out.push((f.name.clone(), nodes));
        }
    }
    Ok((out, placed))
}

/// Gives a model these faces, where it is defined and wherever it is placed; and how many times that is.
pub fn set(p: &Package, model: &Model, faces: &[Face]) -> Res<(Changed, usize)> {
    if faces.iter().any(|f| !(3..=63).contains(&f.points.len())) {
        return Err("A face has 3 to 63 corners.".into());
    }
    let region = (!faces.is_empty()).then(|| {
        let all = faces.iter().map(|f| polygon(f.params(), &f.points));
        group("di", all.collect())
    });
    let (uses, placed) = uses_of(p, model)?;
    if uses.is_empty() {
        return Err(format!(
            "{} is not in any scene, so nothing can hold what is solid of it.",
            model.name
        ));
    }
    let mut out = Vec::new();
    for (name, nodes) in uses {
        let mut z = p.file(&name)?.zed()?.clone();
        for n in nodes.into_iter().rev() {
            replace(&mut z, n, region.as_ref());
        }
        out.push((name, z.to_bytes()));
    }
    Ok((out, placed))
}

/// Which of the world's nodes stop being solid.
#[derive(Default)]
pub struct Which {
    pub nodes: Vec<usize>,
    /// World drawings (`N004`, `N012_0`).
    pub visuals: Vec<String>,
    /// Least and greatest x and z, as `[x, z, x, z]`.
    pub area: Option<[f32; 4]>,
    pub all: bool,
    /// The placed props too, not only what is the world's own.
    pub props: bool,
}

/// The world's nodes that draw something, in the order the world model numbers them.
pub fn drawn_nodes(s: &Scene) -> Vec<usize> {
    s.world().map_or_else(Vec::new, |w| {
        (w..s.z.end(w))
            .filter(|i| s.is_node(*i) && s.z.child(*i, "visuals").is_some())
            .collect()
    })
}

/// Also returns the cleared nodes' names and how many faces they had.
pub fn clear(p: &Package, which: &Which) -> Res<(Changed, Vec<String>, usize)> {
    let f = p.map_file()?;
    let s = Scene::new(f.zed()?);
    let world = s.world().ok_or("The scene has no world.")?;
    let mut wanted: HashSet<usize> = which.nodes.iter().copied().collect();
    if let Some(bad) = wanted.iter().find(|i| **i >= s.z.nodes.len()) {
        return Err(format!("{bad} is not a node of the map's scene."));
    }
    if !which.visuals.is_empty() {
        let drawn = drawn_nodes(&s);
        for v in &which.visuals {
            let number = v
                .strip_prefix(['N', 'n'])
                .and_then(|n| n.split('_').next()?.parse::<usize>().ok());
            let node = number.and_then(|n| drawn.get(n)).ok_or_else(|| {
                format!(
                    "{v} is not a drawing of the world: they are N000 to N{:03}.",
                    drawn.len().max(1) - 1
                )
            })?;
            wanted.insert(*node);
        }
    }
    let (mut hits, mut count) = (Vec::new(), 0);
    for i in world..s.z.end(world) {
        if !s.is_node(i) || s.z.child(i, "di").is_none() {
            continue;
        }
        let own = faces(&s, i);
        let inside = |area| {
            let m = s.matrix(i);
            own.iter().any(|(_, f)| f.moved(&m).is_in(area))
        };
        let open = which.props || s.reference(i).is_empty();
        if wanted.contains(&i) || open && (which.all || which.area.is_some_and(inside)) {
            hits.push(i);
            count += own.len();
        }
    }
    let names = hits.iter().map(|i| s.node(*i).name.clone()).collect();
    if hits.is_empty() {
        return Ok((Vec::new(), names, 0));
    }
    let mut z = s.z.clone();
    for i in hits.into_iter().rev() {
        replace(&mut z, i, None);
    }
    Ok((vec![(f.name.clone(), z.to_bytes())], names, count))
}

/// What is solid as an answer. `args`: model, area, maxFaces.
pub fn describe(p: &Package, args: &Value) -> Res<Value> {
    let row =
        |f: &Face| json!({ "material": f.profile.material, "up": f.is_up(), "points": f.points });
    if let Some(name) = args["model"].as_str() {
        let m = p
            .resolve(name)
            .ok_or_else(|| format!("The package has no model {name}."))?;
        let own = of_model(p, m)?;
        let faces: Vec<_> = own.iter().map(row).collect();
        return Ok(json!({ "model": m.name, "faceCount": faces.len(), "faces": faces }));
    }
    let area: Option<[f32; 4]> = match &args["area"] {
        Value::Null => None,
        v => {
            let v = v.as_array().into_iter().flatten();
            let v: Vec<f32> = v.filter_map(|v| v.as_f64().map(|v| v as f32)).collect();
            Some(
                v.try_into()
                    .map_err(|_| "\"area\" is [minX, minZ, maxX, maxZ].")?,
            )
        }
    };
    let most = args["maxFaces"].as_u64().unwrap_or(200).min(20000) as usize;
    let s = Scene::new(p.map_file()?.zed()?);
    let mut counts = [(HashSet::new(), 0usize), (HashSet::new(), 0usize)];
    let (mut listed, mut left) = (Vec::new(), 0);
    for (i, f) in world_faces(&s) {
        let prop = !s.reference(i).is_empty();
        counts[prop as usize].0.insert(i);
        counts[prop as usize].1 += 1;
        if area.is_some_and(|a| !f.is_in(a)) {
            continue;
        }
        if listed.len() >= most {
            left += 1;
            continue;
        }
        let mut row = row(&f);
        row["geoIndex"] = json!(i);
        row["node"] = json!(s.node(i).name);
        row["kind"] = json!(if prop { "prop" } else { "world" });
        listed.push(row);
    }
    let bare: Vec<Value> =
        p.instances()?
            .iter()
            .filter_map(|i| {
                let At::Geo(n) = i.at else { return None };
                let kind = p.resolve(&i.model)?.kind;
                (i.kind == Kind::Reference
                && s.z.child(n, "di").is_none()
                && !matches!(kind, ModelKind::Character | ModelKind::Weapon | ModelKind::Sky))
            .then(|| json!({ "geoIndex": n, "model": i.model, "position": position_of(&i.matrix) }))
            })
            .collect();
    let [world, props] = counts.map(|(n, f)| json!({ "nodes": n.len(), "faces": f }));
    Ok(json!({
        "world": world, "props": props,
        "withoutCollisionCount": bare.len(), "withoutCollision": &bare[..bare.len().min(200)],
        "faces": listed, "facesLeftOut": left,
    }))
}

// -- climbing

const CLIMB: [u8; 12] = [0, 0, 0, 0, 3, 0, 0, 0, 0x12, 0x1C, 0x40, 0x44];
const LADDER: [u8; 12] = [0, 4, 0, 0, 3, 0, 0, 0, 0x12, 0, 0x20, 0x44];
const LADDER_PAIR: [u8; 12] = [0, 0, 0, 0, 3, 0, 0, 0, 0x12, 0, 0x28, 0x44];

/// Makes a side of a node's room climbable, or one of its four-cornered faces.
pub fn traversal(
    p: &Package,
    node: usize,
    face: Option<usize>,
    side: &str,
    kind: &str,
) -> Res<Changed> {
    let profile = match kind {
        "climb" => CLIMB,
        "ladder" => LADDER,
        _ => return Err("\"profile\" is climb or ladder.".into()),
    };
    let f = p.map_file()?;
    let s = Scene::new(f.zed()?);
    let region = s.z.child(node, "di");
    if let Some(face) = face {
        let known = region.is_some_and(|r| s.z.children(r).contains(&face))
            && s.part(face, "points").is_some_and(|d| d.len() == 64)
            && s.part(face, "params").is_some_and(|d| d.len() == 12);
        let at = s.z.child(face, "params").filter(|_| known);
        let at = at.ok_or("\"face\" is not a four-cornered face of this node.")?;
        return Ok(vec![(f.name.clone(), splice(&f.data, at, &profile)?)]);
    }
    let [min, max] = s
        .part(node, "nparams")
        .and_then(geo::bounds)
        .ok_or("The scene does not say how large this node is.")?;
    let (across, out, up) = match side {
        "+Z" | "-Z" => (0, 2, side == "+Z"),
        "+X" | "-X" => (2, 0, side == "+X"),
        _ => return Err("\"side\" is +X, -X, +Z or -Z.".into()),
    };
    if max[1] <= min[1] || max[across] <= min[across] {
        return Err("This side of the node has no area.".into());
    }
    let points = [0, 1, 2, 3].map(|i| {
        let far = (i == 1 || i == 2) != (side == "+Z" || side == "-X");
        let mut c = [0.; 3];
        c[out] = if up { max[out] } else { min[out] };
        c[across] = if far { max[across] } else { min[across] };
        c[1] = if i < 2 { max[1] } else { min[1] };
        c
    });
    let mut z = s.z.clone();
    let tree = polygon(profile.to_vec(), &points);
    match region {
        Some(r) => z.append(r, &tree),
        None => z.append(node, &group("di", vec![tree])),
    };
    Ok(vec![(f.name.clone(), z.to_bytes())])
}

/// A ladder as the game's maps make them: a node that draws nothing, with a face to climb and one above it, the
/// other way, to climb down from. It faces `yaw` degrees about Y, 0 being +Z. Also returns its record and name.
pub fn add_ladder(
    p: &Package,
    foot: Vec3,
    top: f32,
    yaw: f32,
    width: f32,
    name: Option<&str>,
) -> Res<(Changed, usize, String)> {
    if top - foot[1] < 4. {
        return Err("\"top\" is at least 4 above the ladder's foot.".into());
    }
    if width <= 0. || width > 64. {
        return Err("\"width\" is more than 0 and at most 64.".into());
    }
    let f = p.map_file()?;
    let s = Scene::new(f.zed()?);
    let world = s.world().ok_or("The scene has no world.")?;
    let children =
        s.z.child(world, "children")
            .ok_or("The world has no list to put a ladder in.")?;
    let taken = |n: &str| {
        s.z.nodes[world..s.z.end(world)]
            .iter()
            .any(|x| x.name.eq_ignore_ascii_case(n))
    };
    let name = match name {
        Some(n) if taken(n) => return Err(format!("The map already has a {n}.")),
        Some(n) => n.to_owned(),
        None => (1..)
            .map(|i| format!("ladderdown_{i}"))
            .find(|n| !taken(n))
            .expect("a free number"),
    };
    let to = inverse(&s.matrix(world)).ok_or("The world has no size.")?;
    let (sin, cos) = yaw.to_radians().sin_cos();
    let corner = |side: f32, y: f32| {
        let r = side * width / 2.;
        apply(&to, [foot[0] + cos * r, y, foot[2] - sin * r])
    };
    let up = [
        corner(-1., top),
        corner(-1., foot[1]),
        corner(1., foot[1]),
        corner(1., top),
    ];
    let down = [
        corner(1., top),
        corner(-1., top),
        corner(-1., top + 10.),
        corner(1., top + 10.),
    ];
    let mut nparams = vec![0; 96];
    for (k, v) in IDENTITY.iter().enumerate() {
        put_f32(&mut nparams, k * 4, *v);
    }
    for k in 0..3 {
        let all = || up.iter().chain(&down).map(|c| c[k]);
        put_f32(&mut nparams, 64 + k * 4, all().fold(f32::MAX, f32::min));
        put_f32(&mut nparams, 76 + k * 4, all().fold(f32::MIN, f32::max));
    }
    put_u32(&mut nparams, 88, 1);
    put_u32(&mut nparams, 92, 0x8000_1051);
    let region = [up, down].map(|c| polygon(LADDER_PAIR.to_vec(), &c));
    let node = group(
        &name,
        vec![leaf("nparams", nparams), group("di", region.into())],
    );
    let mut z = s.z.clone();
    let at = z.append(children, &node);
    Ok((vec![(f.name.clone(), z.to_bytes())], at, name))
}

// -- the AI maps

/// How an AI map's cells came out.
#[derive(Default, Debug)]
pub struct Fit {
    pub cells: usize,
    pub walkable: usize,
    pub changed: usize,
    /// Cells whose floor is outside the heights the map can hold.
    pub clamped: usize,
}

struct Floor {
    face: Face,
    normal: Vec3,
    min: Vec3,
    max: Vec3,
}

impl Floor {
    fn new(face: Face) -> Self {
        let end = |f: fn(f32, f32) -> f32, from: f32| {
            [0, 1, 2].map(|k| face.points.iter().map(|p| p[k]).fold(from, f))
        };
        Self {
            normal: face.normal(),
            min: end(f32::min, f32::MAX),
            max: end(f32::max, f32::MIN),
            face,
        }
    }

    fn height(&self, x: f32, z: f32) -> Option<f32> {
        if !(self.min[0]..=self.max[0]).contains(&x) {
            return None;
        }
        let p = &self.face.points;
        let mut inside = false;
        let mut b = p[p.len() - 1];
        for a in p {
            if (a[2] > z) != (b[2] > z) && x < (b[0] - a[0]) * (z - a[2]) / (b[2] - a[2]) + a[0] {
                inside = !inside;
            }
            b = *a;
        }
        inside.then(|| p[0][1] - dot(self.normal, [x - p[0][0], 0., z - p[0][2]]) / self.normal[1])
    }
}

/// Sets which cells of an AI map can be walked, and how high they are, by what is solid under their middles: the
/// lowest floor there, or the highest. What else a cell says stays.
pub fn fit_grid(p: &Package, map: usize, lowest: bool) -> Res<(Changed, Fit)> {
    let file = p.aimaps()?;
    let grids = points::grids(&file.data);
    let g = grids
        .get(map)
        .ok_or_else(|| format!("There is no AI map {map}: the file has {}.", grids.len()))?;
    let s = Scene::new(p.map_file()?.zed()?);
    let floors: Vec<Floor> = world_faces(&s)
        .into_iter()
        .map(|(_, f)| Floor::new(f))
        .filter(|f| f.normal[1] > 0.3)
        .collect();
    let mut d = file.data.to_vec();
    let mut fit = Fit::default();
    let span = g.max[1] - g.min[1];
    for z in 0..g.height {
        let wz = g.min[2] + (z as f32 + 0.5) * g.scale_z;
        let row: Vec<&Floor> = floors
            .iter()
            .filter(|f| (f.min[2]..=f.max[2]).contains(&wz))
            .collect();
        for x in 0..g.width {
            let Some(at) = g.cell_at(&d, [x, z]) else {
                continue;
            };
            fit.cells += 1;
            let wx = g.min[0] + (x as f32 + 0.5) * g.scale_x;
            let y = row
                .iter()
                .filter_map(|f| f.height(wx, wz))
                .reduce(if lowest { f32::min } else { f32::max });
            let old = [d[at], d[at + 1], d[at + 2]];
            d[at] = d[at] & !0x0B | if y.is_some() { 0x01 } else { 0x0A };
            if let Some(y) = y {
                fit.walkable += 1;
                let mut t = if span > 0. { (y - g.min[1]) / span } else { 0. };
                if !(0. ..=1.).contains(&t) {
                    fit.clamped += 1;
                    t = t.clamp(0., 1.);
                }
                let word = u16(&d, at + 1)?;
                let stored = (word & 0x7FF) as f32 / 2047. * span;
                // Within half a unit is the same floor, as near as a cell can say it.
                if (stored - t * span).abs() > 0.5 {
                    let word = word & !0x7FF | (t * 2047.).round_ties_even() as u16;
                    d[at + 1..at + 3].copy_from_slice(&word.to_le_bytes());
                }
            }
            fit.changed += (old != d[at..at + 3]) as usize;
        }
    }
    let changed = if fit.changed > 0 {
        vec![(file.name.clone(), d)]
    } else {
        Vec::new()
    };
    Ok((changed, fit))
}
