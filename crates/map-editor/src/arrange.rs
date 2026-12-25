//! Where things go: lined up and spread out, scattered by a brush, stood on a slope; and the checks of a map that need
//! it drawn: what floats, what is there twice, and where there is too much.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::{
    matrix::{Matrix, Vec3, about, compose, multiply, position_of, turn},
    scene::{Layer, Scene, Target, cross, dot, length, sub},
    zipper::geo::At,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Align {
    Low,
    Middle,
    High,
    /// As far from one another, from the first to the last.
    Spread,
}

/// The box round an item, in the world.
pub fn bounds(scene: &Scene, item: usize) -> [Vec3; 2] {
    let i = &scene.items[item];
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for corner in 0..8 {
        let p = std::array::from_fn(|k| match corner >> k & 1 {
            0 => i.mesh.min[k],
            _ => i.mesh.max[k],
        });
        let p = crate::matrix::apply(&i.matrix, p);
        for k in 0..3 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    [min, max]
}

/// Where things in these boxes go along an axis: how far each.
pub fn align(boxes: &[[Vec3; 2]], axis: usize, how: Align) -> Vec<f32> {
    let low = |b: &[Vec3; 2]| b[0][axis];
    let high = |b: &[Vec3; 2]| b[1][axis];
    let middle = |b: &[Vec3; 2]| (low(b) + high(b)) / 2.;
    let least = boxes.iter().map(low).fold(f32::MAX, f32::min);
    let most = boxes.iter().map(high).fold(f32::MIN, f32::max);
    if how != Align::Spread {
        return boxes
            .iter()
            .map(|b| match how {
                Align::Low => least - low(b),
                Align::High => most - high(b),
                _ => (least + most) / 2. - middle(b),
            })
            .collect();
    }
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by(|a, b| middle(&boxes[*a]).total_cmp(&middle(&boxes[*b])));
    let mut out = vec![0.; boxes.len()];
    if let [first, .., last] = order[..] {
        let (from, to) = (middle(&boxes[first]), middle(&boxes[last]));
        for (n, i) in order.iter().enumerate() {
            let at = from + (to - from) * n as f32 / (order.len() - 1) as f32;
            out[*i] = at - middle(&boxes[*i]);
        }
    }
    out
}

/// How copies of things follow one another: each a step on from the one before, and turned from it. The step turns along,
/// so steps with a turn go round, and those that also go up are a spiral stair.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Repeat {
    /// How many copies, without the first.
    pub count: usize,
    pub step: Vec3,
    /// Degrees about Y.
    pub turn: f32,
    /// Copies stand as high above the ground as what they are of.
    pub ground: bool,
}

/// The most copies made at once.
pub const COPIES: usize = 500;

/// What brings things to where each copy of them is, `pivot` being where they turn about.
pub fn repeat(by: &Repeat, pivot: Vec3) -> Vec<Matrix> {
    let mut at = pivot;
    (1..=by.count.min(COPIES))
        .map(|n| {
            // Not turned a bit more each time, which would add up.
            let along = turn([0., 1., 0.], by.turn * (n - 1) as f32);
            let step = crate::matrix::apply_direction(&along, by.step);
            at = std::array::from_fn(|k| at[k] + step[k]);
            let mut m = about(pivot, &turn([0., 1., 0.], by.turn * n as f32));
            for k in 0..3 {
                m[12 + k] += at[k] - pivot[k];
            }
            m
        })
        .collect()
}

/// How far the ground rises from under `from` to under each of `places`, followed from one to the next so that it is not
/// lost to what is over it. Where there is none it stays as it was.
pub fn rises(scene: &Scene, from: Vec3, places: &[Vec3], skip: &HashSet<usize>) -> Vec<f32> {
    let under = |[x, _, z]: Vec3, high: f32| scene.ground([x, high, z], skip).map(|g| g.y);
    let Some(first) = under(from, from[1] + 1.) else {
        return vec![0.; places.len()];
    };
    let (mut last, mut before) = (first, from);
    places
        .iter()
        .map(|p| {
            // As steep as 45 degrees up.
            let far = (p[0] - before[0]).hypot(p[2] - before[2]);
            if let Some(y) = under(*p, last + far.max(4.)) {
                last = y;
            }
            before = *p;
            last - first
        })
        .collect()
}

/// The turn that stands something on a slope: its up along `normal`.
pub fn lean(normal: Vec3) -> Matrix {
    let up = [0., 1., 0.];
    let axis = cross(up, normal);
    let sin = length(axis);
    if sin < 1e-6 {
        return compose([0.; 3], 0., 1.);
    }
    turn(
        axis.map(|v| v / sin),
        sin.atan2(dot(up, normal)).to_degrees(),
    )
}

/// Chance, the same for the same start.
pub struct Chance(pub u64);

impl Chance {
    /// From 0 up to 1.
    pub fn roll(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn between(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.roll()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Brush {
    pub radius: f32,
    /// The least room between two.
    pub spacing: f32,
    /// How much of the room there is gets filled, up to 1.
    pub density: f32,
    /// The steepest ground it paints on, in degrees.
    pub slope: f32,
}

/// New places on the ground round `at`, none nearer than the spacing to one another or to what is in `taken`.
pub fn scatter(
    scene: &Scene,
    at: Vec3,
    brush: &Brush,
    taken: &mut Vec<Vec3>,
    chance: &mut Chance,
) -> Vec<(Vec3, Vec3)> {
    let mut out = Vec::new();
    let room = (brush.radius / brush.spacing.max(0.1)).powi(2) * brush.density.clamp(0., 1.);
    let least = brush.slope.to_radians().cos();
    for _ in 0..(room.ceil() as usize).clamp(1, 500) {
        let (far, way) = (
            chance.roll().sqrt() * brush.radius,
            chance.roll() * std::f32::consts::TAU,
        );
        let (x, z) = (at[0] + far * way.cos(), at[2] + far * way.sin());
        if taken
            .iter()
            .any(|t| (t[0] - x).hypot(t[2] - z) < brush.spacing)
        {
            continue;
        }
        // From over a slope's top, not from the roof over it.
        let from = at[1] + brush.radius.max(4.);
        let Some(g) = scene.ground([x, from, z], &HashSet::new()) else {
            continue;
        };
        if g.normal[1] < least {
            continue;
        }
        let place = [x, g.y, z];
        taken.push(place);
        out.push((place, g.normal));
    }
    out
}

/// More than this above what is under it, it floats.
const FLOATS: f32 = 1.;
/// The side of the squares the triangles are counted in.
const SQUARE: f32 = 256.;

/// What is wrong with how a map is laid out, as `validate` reports it.
pub fn check(scene: &Scene) -> Vec<Value> {
    let mut out = Vec::new();
    let mut add = |severity: &str, code: &str, message: String, at: At| {
        let mut p = json!({ "severity": severity, "code": code, "message": message });
        let (key, index) = at.key();
        p[key] = json!(index);
        out.push(p);
    };
    let mut seen: HashMap<(&str, [i32; 3]), &str> = HashMap::new();
    let mut squares: HashMap<[i32; 2], (usize, Vec<At>)> = HashMap::new();
    for (n, item) in scene.items.iter().enumerate() {
        let Target::Instance(i) = item.target else {
            continue;
        };
        if !matches!(item.layer, Layer::Props | Layer::Clutter) {
            continue;
        }
        let i = &scene.instances[i];
        let [low, high] = bounds(scene, n);
        let at = position_of(&item.matrix);
        let middle = [
            (low[0] + high[0]) / 2.,
            low[1] + 0.5,
            (low[2] + high[2]) / 2.,
        ];
        let gap = scene
            .ground(middle, &HashSet::from([n]))
            .map(|g| low[1] - g.y);
        if let Some(gap) = gap.filter(|g| *g > FLOATS) {
            let severity = if item.layer == Layer::Clutter {
                "warning"
            } else {
                "info"
            };
            let text = format!(
                "{} ({}) floats {gap:.1} units above what is under it.",
                i.name, i.model
            );
            add(severity, "floating", text, i.at);
        }
        let place = at.map(|v| (v / 0.05).round() as i32);
        match seen.get(&(i.model.as_str(), place)) {
            Some(first) => {
                let text = format!(
                    "{} is a second {} on top of {first}: delete one.",
                    i.name, i.model
                );
                add("warning", "stacked", text, i.at);
            }
            None => {
                seen.insert((&i.model, place), &i.name);
            }
        }
        let count: usize = item.mesh.parts.iter().map(|p| p.triangles.len()).sum();
        let square = squares
            .entry([at[0], at[2]].map(|v| (v / SQUARE).floor() as i32))
            .or_default();
        square.0 += count;
        square.1.push(i.at);
    }
    let usual = squares.values().map(|s| s.0).sum::<usize>() as f32 / squares.len().max(1) as f32;
    let mut dense: Vec<_> = squares
        .iter()
        .filter(|(_, (n, all))| {
            squares.len() >= 4 && all.len() > 1 && *n as f32 > (usual * 4.).max(15_000.)
        })
        .collect();
    dense.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    for ([x, z], (n, all)) in dense.into_iter().take(5) {
        let text = format!(
            "The {SQUARE} by {SQUARE} units at ({}, {}) draw {n} triangles in {} things, {:.1} times what is usual here.",
            *x as f32 * SQUARE,
            *z as f32 * SQUARE,
            all.len(),
            *n as f32 / usual
        );
        add("info", "dense-area", text, all[0]);
    }
    out
}

/// Nearest corner of an item to a pixel, within `reach` pixels.
pub fn corner_at(
    scene: &Scene,
    item: usize,
    camera: &crate::render::Camera,
    size: [usize; 2],
    at: [f32; 2],
    reach: f32,
) -> Option<Vec3> {
    let i = &scene.items[item];
    i.mesh
        .parts
        .iter()
        .flat_map(|p| &p.vertices)
        .filter_map(|v| {
            let p = crate::matrix::apply(&i.matrix, v.position);
            let [x, y, far] = camera.project(p, size)?;
            let off = (x - at[0]).hypot(y - at[1]);
            // Of two as near on the screen, the one in front.
            (off <= reach).then_some((off + far * 1e-3, p))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p)
}

/// A thing's matrix once it stands on the ground under it, by the lowest of it. None where there is no ground.
pub fn dropped(scene: &Scene, item: usize, skip: &HashSet<usize>) -> Option<Matrix> {
    let [low, high] = bounds(scene, item);
    let m = scene.items[item].matrix;
    let at = position_of(&m);
    let from = [at[0], (low[1] + high[1]) / 2. + 0.5, at[2]];
    let g = scene.ground(from, skip)?;
    Some(multiply(&compose([0., g.y - low[1], 0.], 0., 1.), &m))
}

/// How far two places are, in units and in metres.
pub fn distance(a: Vec3, b: Vec3) -> (f32, f32) {
    let far = length(sub(b, a));
    (far, far / 10.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture::Folder, zipper::package::Package};

    fn scene(name: &str) -> Scene {
        let dir = Folder::new(name);
        Scene::build(&Package::open(&dir.zdb()).unwrap(), None).unwrap()
    }

    #[test]
    fn lines_up_and_spreads() {
        let at = |x: f32| [[x, 0., 0.], [x + 2., 1., 1.]];
        let boxes = [at(0.), at(3.), at(10.)];
        assert_eq!(align(&boxes, 0, Align::Low), [0., -3., -10.]);
        assert_eq!(align(&boxes, 0, Align::High), [10., 7., 0.]);
        assert_eq!(align(&boxes, 0, Align::Middle), [5., 2., -5.]);
        assert_eq!(align(&boxes, 0, Align::Spread), [0., 2., 0.]);
    }

    #[test]
    fn copies_go_on_in_a_row_and_round() {
        let by = Repeat {
            count: 3,
            step: [4., 1., 0.],
            turn: 0.,
            ground: false,
        };
        let at = |m: &Matrix, p: Vec3| crate::matrix::apply(m, p);
        let near = |a: Vec3, b: Vec3| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3);
        let row = repeat(&by, [9., 9., 9.]);
        assert_eq!(row.len(), 3);
        assert!(near(at(&row[2], [1., 2., 3.]), [13., 5., 3.]));
        // Four steps with a quarter turn each are back where they began, and three are not.
        let pivot = [10., 0., 20.];
        let square = Repeat {
            count: 4,
            step: [4., 0., 0.],
            turn: 90.,
            ..by
        };
        let round = repeat(&square, pivot);
        assert!(near(at(&round[3], pivot), pivot) && !near(at(&round[2], pivot), pivot));
        assert!(near(at(&round[3], [11., 0., 20.]), [11., 0., 20.]));
        assert!(near(at(&round[0], pivot), [14., 0., 20.]));
        let many = Repeat {
            count: 1_000_000,
            ..by
        };
        assert_eq!(repeat(&many, pivot).len(), COPIES);
    }

    #[test]
    fn copies_follow_the_ground() {
        let s = hills("follow", 60, 0);
        let none = HashSet::new();
        let ground = |x: f32| s.ground([x, 1e5, 300.], &none).unwrap().y;
        let places: Vec<Vec3> = (1..40).map(|i| [100. + i as f32 * 5., 0., 300.]).collect();
        let first = [100., ground(100.) + 2., 300.];
        for (p, up) in places.iter().zip(rises(&s, first, &places, &none)) {
            assert!((up - (ground(p[0]) - ground(100.))).abs() < 1e-3, "{p:?}");
        }
        // Off the map it stays as it was last.
        let off = rises(&s, first, &[places[3], [-500., 0., 0.]], &none);
        assert_eq!(off[0], off[1]);
    }

    /// Hills of `wide` by `wide` squares, with crates about them.
    fn hills(name: &str, wide: usize, crates: usize) -> Scene {
        use crate::scene::{Item, Mesh, Part, Triangle, Vertex};
        let base = scene(name);
        let high = |x: usize, z: usize| (x as f32 * 0.7).sin() * 6. + (z as f32 * 0.4).cos() * 9.;
        let mut parts = Vec::new();
        for z in 0..wide {
            for x in (0..wide).step_by(100) {
                let end = (x + 100).min(wide);
                let corner = |x: usize, z: usize| Vertex {
                    position: [x as f32 * 10., high(x, z), z as f32 * 10.],
                    uv: [0.; 2],
                    color: [1.; 4],
                };
                let vertices: Vec<_> = (x..=end)
                    .flat_map(|x| [corner(x, z), corner(x, z + 1)])
                    .collect();
                let triangles = (0..(end - x) as u16 * 2).map(|i| Triangle {
                    corners: [i, i + 1, i + 2],
                    front_only: false,
                });
                let mut part = Part {
                    vertices,
                    triangles: triangles.collect(),
                    picture: None,
                    blend: false,
                    alpha_test: 0.,
                    sky: false,
                    center: [0.; 3],
                    radius: 0.,
                };
                part.bound();
                parts.push(part);
            }
        }
        let far = wide as f32 * 10.;
        let world = Mesh {
            parts,
            min: [0., -15., 0.],
            max: [far, 15., far],
        };
        let one = &base.items[1];
        let item = |mesh: std::sync::Arc<Mesh>, matrix, layer, target| Item {
            mesh,
            matrix,
            layer,
            target,
        };
        let flat = compose([0.; 3], 0., 1.);
        let mut items = vec![item(
            std::sync::Arc::new(world),
            flat,
            Layer::World,
            Target::Instance(0),
        )];
        items.extend((0..crates).map(|n| {
            // Spread about, some of them on others, turned, and of other sizes.
            let on = |by: usize| (n * by % 9973) as f32 / 9973. * far;
            let at = [on(7919), (n % 40) as f32, on(3571)];
            let m = compose(at, n as f32 * 13., 1. + (n % 5) as f32);
            item(one.mesh.clone(), m, one.layer, one.target)
        }));
        let mut s = base.with(items);
        s.instances = base.instances;
        s
    }

    #[test]
    fn the_ground_is_found_as_by_looking_at_everything() {
        let s = hills("hills", 60, 150);
        let mut chance = Chance(3);
        let mut found = HashSet::new();
        for i in 0..1500 {
            // Half of them on or right by a crate.
            let by = position_of(&s.items[1 + i % 150].matrix);
            let mut on = |high: f32, by: f32| match i % 4 {
                0 | 1 => by + chance.between(-3., 3.),
                _ => chance.between(-20., high),
            };
            let at = [on(620., by[0]), [1e5, 25.][i % 2], on(620., by[2])];
            let skip = HashSet::from([i % 151]);
            let all = s.ground_of_all(at, &skip).map(|g| (g.item, g.y, g.normal));
            let near = s.ground(at, &skip).map(|g| (g.item, g.y, g.normal));
            assert_eq!(near, all, "{at:?}");
            found.extend(near.map(|g| g.0));
        }
        assert!(found.len() > 20 && found.contains(&0));
    }

    #[test]
    fn finds_the_ground_and_drops_on_it() {
        let s = scene("ground");
        let all = HashSet::new();
        // On the crate, then beside it on the floor.
        let top = s.ground([10.2, 50., 20.3], &all).unwrap();
        assert!((top.y - 2.).abs() < 1e-3 && top.item == 1 && top.normal[1] > 0.99);
        assert_eq!(
            s.ground([10.2, 50., 20.3], &HashSet::from([1])).unwrap().y,
            0.
        );
        assert!(s.ground([10., -5., 20.], &all).is_none());
        let mut s = scene("ground");
        s.items[1].matrix[13] = 30.;
        let m = dropped(&s, 1, &HashSet::from([1])).unwrap();
        assert!(m[13].abs() < 1e-3);
        assert!(check(&s).iter().any(|p| p["code"] == "floating"));
    }

    #[test]
    fn a_brush_keeps_its_room() {
        let s = scene("brush");
        let brush = Brush {
            radius: 20.,
            spacing: 4.,
            density: 1.,
            slope: 40.,
        };
        let mut taken = vec![[50., 0., 50.]];
        let new = scatter(&s, [50., 0., 50.], &brush, &mut taken, &mut Chance(7));
        assert!(new.len() > 5 && taken.len() == new.len() + 1);
        for (i, a) in taken.iter().enumerate() {
            assert!(
                taken[..i]
                    .iter()
                    .all(|b| (a[0] - b[0]).hypot(a[2] - b[2]) >= 4.)
            );
        }
        let up = crate::matrix::apply_direction(&lean([0.6, 0.8, 0.]), [0., 1., 0.]);
        assert!((up[0] - 0.6).abs() < 1e-5 && (up[1] - 0.8).abs() < 1e-5);
    }
}
