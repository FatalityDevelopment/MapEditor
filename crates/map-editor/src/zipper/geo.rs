//! A `*_GEO.ZED` scene: named nodes with a placement and bounds (`nparams`), what they draw (`visuals`), the model
//! they stand for (`model_name`), what is solid (`di`) and the nodes under them (`children`).

use std::collections::HashMap;

use crate::{
    bytes::{f32, latin1, u32},
    matrix::{IDENTITY, Matrix, Vec3, looks_like_transform, multiply},
};

use super::{
    clutter,
    model::Unit,
    zed::{Node, Zed},
};

/// Records that belong to a node and are not nodes themselves.
const PARTS: [&str; 11] = [
    "models",
    "children",
    "visuals",
    "vis",
    "nparams",
    "vparams",
    "model_name",
    "di",
    "params",
    "points",
    "matrix_id",
];

/// A scene over its file's records; a node is its record's index.
pub struct Scene<'a> {
    pub z: &'a Zed,
    parents: Vec<Option<usize>>,
    by_name: HashMap<&'a str, Vec<usize>>,
}

/// Something the map places.
#[derive(Clone, Debug)]
pub struct Instance {
    pub kind: Kind,
    pub model: String,
    pub name: String,
    /// The names down to it, with slashes.
    pub path: String,
    pub matrix: Matrix,
    /// Its record in the scene, or its place in the clutter.
    pub at: At,
    /// Whether the package has its model.
    pub resolved: bool,
    /// It cannot be moved.
    pub fixed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The map itself.
    Model,
    /// A placed prop.
    Reference,
    /// Draws something no model is known for.
    Visuals,
    Clutter,
    /// A sky that is placed like the rest, as in other games.
    Sky,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Model => "model",
            Kind::Reference => "reference",
            Kind::Visuals => "visuals",
            Kind::Clutter => "clutter",
            Kind::Sky => "sky",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum At {
    Geo(usize),
    Clutter(usize),
    /// In a map of another game, by its place among what the map has.
    Placed(usize),
}

impl At {
    /// What edits and answers call it.
    pub fn key(self) -> (&'static str, usize) {
        match self {
            At::Geo(i) => ("geoIndex", i),
            At::Clutter(i) => ("clutterIndex", i),
            At::Placed(i) => ("placedIndex", i),
        }
    }

    /// The one `v` names by such a key.
    pub fn of(v: &serde_json::Value) -> Option<Self> {
        let index = |key: &str| v[key].as_u64().map(|i| i as usize);
        index("geoIndex")
            .map(At::Geo)
            .or_else(|| index("clutterIndex").map(At::Clutter))
            .or_else(|| index("placedIndex").map(At::Placed))
    }
}

/// A placement read from an `nparams`, or none when it does not look like one.
pub fn transform(nparams: &[u8]) -> Matrix {
    let m: Matrix = std::array::from_fn(|k| f32(nparams, k * 4).unwrap_or(f32::NAN));
    if looks_like_transform(&m) {
        m
    } else {
        IDENTITY
    }
}

/// The box in an `nparams`: floats 16 to 21.
pub fn bounds(nparams: &[u8]) -> Option<[Vec3; 2]> {
    let v = |at: usize| -> Option<Vec3> {
        let v = [0, 4, 8].map(|k| f32(nparams, at + k).unwrap_or(f32::NAN));
        v.iter().all(|f| f.is_finite()).then_some(v)
    };
    Some([v(64)?, v(76)?])
}

impl<'a> Scene<'a> {
    pub fn new(z: &'a Zed) -> Self {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, n) in z.nodes.iter().enumerate() {
            by_name.entry(n.name.as_str()).or_default().push(i);
        }
        Self {
            z,
            parents: z.parents(),
            by_name,
        }
    }

    pub fn node(&self, i: usize) -> &'a Node {
        &self.z.nodes[i]
    }

    pub fn part(&self, i: usize, name: &str) -> Option<&'a [u8]> {
        self.z
            .child(i, name)
            .map(|c| self.z.nodes[c].data.as_slice())
    }

    /// Whether the record is a node of the scene, with a placement.
    pub fn is_node(&self, i: usize) -> bool {
        i < self.z.nodes.len()
            && !PARTS.contains(&self.node(i).name.as_str())
            && self.z.child(i, "nparams").is_some()
    }

    /// The node of a model: of several with its name, the first that has something to draw under it.
    pub fn find(&self, model: &str) -> Option<usize> {
        let found = self.by_name.get(model)?;
        found
            .iter()
            .copied()
            .find(|&i| {
                self.z.nodes[i + 1..self.z.end(i)]
                    .iter()
                    .any(|n| n.name == "visuals" || n.name == "children")
            })
            .or(found.first().copied())
    }

    /// Where the map starts. Beside it the scene has the models it places, which are drawn only where placed.
    pub fn world(&self) -> Option<usize> {
        self.find("worldmodel")
    }

    pub fn local(&self, i: usize) -> Matrix {
        self.part(i, "nparams").map_or(IDENTITY, transform)
    }

    /// What the nodes above place it by.
    pub fn parent_matrix(&self, i: usize) -> Matrix {
        let mut m = IDENTITY;
        let mut at = self.parents[i];
        while let Some(p) = at {
            if self.is_node(p) {
                m = multiply(&self.local(p), &m);
            }
            at = self.parents[p];
        }
        m
    }

    pub fn matrix(&self, i: usize) -> Matrix {
        multiply(&self.parent_matrix(i), &self.local(i))
    }

    pub fn reference(&self, i: usize) -> String {
        self.part(i, "model_name")
            .map(|d| clean(&ascii(d)))
            .unwrap_or_default()
    }

    /// The node's own drawings, each its `vparams` flags.
    fn visuals(&self, i: usize) -> Vec<Option<u32>> {
        let Some(group) = self.z.child(i, "visuals") else {
            return Vec::new();
        };
        self.z
            .children(group)
            .into_iter()
            .filter(|v| self.node(*v).name == "vis")
            .map(|v| u32(self.part(v, "vparams")?, 0).ok())
            .collect()
    }

    /// The first flags under the node, its own first.
    pub fn flags(&self, i: usize) -> Option<u32> {
        self.visuals(i)
            .into_iter()
            .flatten()
            .next()
            .or_else(|| self.z.children(i).into_iter().find_map(|c| self.flags(c)))
    }

    /// Everything the map places. A node that is a model is placed once, with all under it; one that names a model
    /// is always placed.
    pub fn instances(&self, has: &dyn Fn(&str) -> bool) -> Vec<Instance> {
        let mut out = Vec::new();
        match self.world() {
            Some(w) => self.visit(w, &IDENTITY, "", false, has, &mut out),
            None => {
                let mut at = 0;
                while at < self.z.nodes.len() {
                    self.visit(at, &IDENTITY, "", false, has, &mut out);
                    at = self.z.end(at);
                }
            }
        }
        out
    }

    fn visit(
        &self,
        i: usize,
        parent: &Matrix,
        trail: &str,
        mut covered: bool,
        has: &dyn Fn(&str) -> bool,
        out: &mut Vec<Instance>,
    ) {
        let (mut matrix, mut path) = (*parent, trail.to_owned());
        if self.is_node(i) {
            matrix = multiply(parent, &self.local(i));
            path = format!("{trail}/{}", self.node(i).name);
            let name = clean(&self.node(i).name);
            let reference = self.reference(i);
            let mut put = |kind, model: &str, resolved| {
                out.push(Instance {
                    kind,
                    model: model.to_owned(),
                    name: name.clone(),
                    path: path.clone(),
                    matrix,
                    at: At::Geo(i),
                    resolved,
                    fixed: false,
                });
            };
            if !reference.is_empty() && has(&reference) {
                put(Kind::Reference, &reference, true);
            } else if !covered && has(&name) {
                put(Kind::Model, &name, true);
                covered = true;
            } else if !covered && self.z.child(i, "visuals").is_some() {
                put(Kind::Visuals, &name, false);
            } else if !covered && !reference.is_empty() {
                put(Kind::Reference, &reference, false);
            }
        }
        for c in self.z.children(i) {
            if !matches!(
                self.node(c).name.as_str(),
                "nparams" | "visuals" | "model_name" | "di"
            ) {
                self.visit(c, &matrix, &path, covered, has, out);
            }
        }
    }

    /// Where a model's drawings go. Its MDL names each `N<node>_<visual>`: the node is counted down its scene node's
    /// tree among those that draw (or among all: whichever places more), the visual within it.
    pub fn placements(&self, root: usize, keys: &[&str]) -> HashMap<String, Placement<'a>> {
        let mut nodes = Vec::new();
        self.walk(root, IDENTITY, &mut nodes);
        let drawing: Vec<&Walked> = nodes.iter().filter(|n| !n.visuals.is_empty()).collect();
        let all: Vec<&Walked> = nodes.iter().collect();
        let attempt = |list: &[&Walked]| -> HashMap<String, Placement<'a>> {
            keys.iter()
                .filter_map(|key| {
                    let (node, visual) = parse_key(key)?;
                    let n = list.get(node)?;
                    Some((
                        key.to_lowercase(),
                        Placement {
                            matrix: n.matrix,
                            unit: n.visuals.get(visual)?.map(Unit::of_flags),
                            node: &self.node(n.node).name,
                        },
                    ))
                })
                .collect()
        };
        let (by_drawing, by_all) = (attempt(&drawing), attempt(&all));
        if by_all.len() > by_drawing.len() {
            by_all
        } else {
            by_drawing
        }
    }

    fn walk(&self, i: usize, matrix: Matrix, out: &mut Vec<Walked>) {
        out.push(Walked {
            node: i,
            matrix,
            visuals: self.visuals(i),
        });
        if let Some(group) = self.z.child(i, "children") {
            for c in self.z.children(group) {
                self.walk(c, multiply(&matrix, &self.local(c)), out);
            }
        }
    }
}

struct Walked {
    node: usize,
    matrix: Matrix,
    visuals: Vec<Option<u32>>,
}

/// Where one drawing of a model goes, in the model's space.
pub struct Placement<'a> {
    pub matrix: Matrix,
    pub unit: Option<Unit>,
    pub node: &'a str,
}

/// `N3_LOD0_V2` is node 3, visual 2. A closing `_L` marks another way to draw it.
fn parse_key(key: &str) -> Option<(usize, usize)> {
    let mut parts: Vec<&str> = key.trim().split('_').collect();
    if parts.last().is_some_and(|p| p.eq_ignore_ascii_case("L")) {
        parts.pop();
    }
    let (first, rest) = parts.split_first()?;
    let node = first.strip_prefix(['N', 'n'])?.parse().ok()?;
    let mut visual = None;
    for p in rest {
        let digits = p.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        visual = Some(digits.parse().ok()?);
    }
    Some((node, visual?))
}

/// What the clutter places, as instances.
pub fn clutter_instances(
    placed: &[clutter::Placement],
    has: &dyn Fn(&str) -> bool,
) -> Vec<Instance> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    placed
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let n = counts.entry(&p.model).or_default();
            *n += 1;
            Instance {
                kind: Kind::Clutter,
                model: p.model.clone(),
                name: p.model.clone(),
                path: format!("/clutter/{}/{}", p.model, *n - 1),
                matrix: p.matrix,
                at: At::Clutter(i),
                resolved: has(&p.model),
                fixed: false,
            }
        })
        .collect()
}

// -- names

pub fn ascii(data: &[u8]) -> String {
    latin1(data)
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .collect::<String>()
        .trim()
        .to_owned()
}

/// `m51 {m51}` is m51: what is in braces wins over what is before them.
pub fn clean(name: &str) -> String {
    let name = name.trim();
    let Some((before, after)) = name.split_once('{') else {
        return name.to_owned();
    };
    match after.split_once('}') {
        Some((inside, _)) if !inside.is_empty() => inside.trim().to_owned(),
        _ => before.trim().to_owned(),
    }
}

fn compact(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Without `_LO` and then `_<digits>`, which tell copies of a model apart.
fn strip_suffix(name: &str) -> &str {
    let name = name.trim();
    let name = name
        .len()
        .checked_sub(3)
        .filter(|&at| name.is_char_boundary(at) && name[at..].eq_ignore_ascii_case("_lo"))
        .map_or(name, |at| &name[..at]);
    match name.rsplit_once('_') {
        Some((stem, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    }
}

/// Every key a scene's name may match a model by.
pub fn variants(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |base: &str| {
        let lower = base.to_lowercase();
        if lower.is_empty() {
            return;
        }
        let short = strip_suffix(&lower);
        for v in [
            lower.clone(),
            compact(&lower),
            short.to_owned(),
            compact(short),
            format!("mesh_{lower}"),
            format!("mesh_{short}"),
            compact(&format!("mesh{lower}")),
            compact(&format!("mesh{short}")),
        ] {
            if !v.is_empty() && !out.contains(&v) {
                out.push(v);
            }
        }
    };
    let cleaned = clean(name);
    add(name);
    add(&cleaned);
    // M51 places iw80a2, whose model is the m16a2.
    if [name, &cleaned]
        .iter()
        .any(|n| matches!(n.to_lowercase().as_str(), "iw80a2" | "mesh_iw80a2"))
    {
        for alias in ["m16a2", "m16", "mesh_m16a2", "mesh_m16"] {
            add(alias);
        }
    }
    out
}

/// Whether a model is the sky: sky, sky_m72, mp62_sky, sun. A skyline or a skylight is not.
pub fn is_sky(name: &str) -> bool {
    let n = name.to_lowercase();
    n == "sun" || ["thesun", "flare", "mist"].iter().any(|s| n.starts_with(s)) || has_sky(&n)
}

fn has_sky(lower: &str) -> bool {
    lower.match_indices("sky").any(|(at, _)| {
        let rest = &lower[at + 3..];
        !["line", "light", "scra", "way"]
            .iter()
            .any(|s| rest.starts_with(s))
    })
}

/// Whether a part of the map is its sky, by the name of its node or texture.
pub fn is_sky_part(name: &str) -> bool {
    let n = name.to_lowercase();
    if has_sky(&n) || n.contains("cloud") || n.contains("whispy") {
        return true;
    }
    // The moon, stars and sun's glow, with a number: whole names, so that signs and lamps are not taken.
    let n = n.strip_suffix(".tif").unwrap_or(&n);
    let n = n.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    matches!(n, "moon" | "star" | "stars" | "sun" | "sunglow")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, matrix::position_of};

    #[test]
    fn finds_what_the_map_places() {
        let z = Zed::parse(&fixture::geo()).unwrap();
        let s = Scene::new(&z);
        let i = s.instances(&|n| n == "crate" || n == "worldmodel");
        let kinds: Vec<_> = i.iter().map(|i| (i.kind, i.path.as_str())).collect();
        assert_eq!(
            kinds,
            [
                (Kind::Model, "/worldmodel"),
                (Kind::Reference, "/worldmodel/crate_1"),
                (Kind::Reference, "/worldmodel/crate_2"),
            ]
        );
        assert_eq!(position_of(&i[1].matrix), [10., 0., 20.]);
        let At::Geo(at) = i[1].at else { panic!() };
        assert_eq!(s.matrix(at), i[1].matrix);
    }

    #[test]
    fn reads_drawing_names() {
        assert_eq!(parse_key("N3_2"), Some((3, 2)));
        assert_eq!(parse_key("n12_LOD0_V7_L"), Some((12, 7)));
        assert_eq!(parse_key("N1"), None);
        assert_eq!(parse_key("X1_2"), None);
    }

    #[test]
    fn matches_names_loosely() {
        assert_eq!(clean("m51 {m51_a}"), "m51_a");
        assert!(variants("Crate_12_LO").contains(&"crate".into()));
        assert!(variants("iw80a2").contains(&"m16a2".into()));
        assert!(is_sky("mp62_sky") && !is_sky("skylight") && !is_sky("mp_skyline"));
        assert!(is_sky_part("moon_1.tif") && !is_sky_part("moonlamp"));
    }
}
