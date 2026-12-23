//! Makes a mesh simpler: edges are taken out, those that change its form least first (Garland and Heckbert's
//! quadrics), until few enough triangles are left. Open edges keep their place, and no triangle is turned over.

use std::{
    cmp::{Ordering, Reverse},
    collections::{BinaryHeap, HashMap, HashSet},
};

use super::{Mesh, weld};

type Place = [f64; 3];
/// A symmetric 4x4 matrix's ten numbers.
type Quadric = [f64; 10];

fn sub(a: Place, b: Place) -> Place {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Place, b: Place) -> Place {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Place, b: Place) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: Place) -> Option<Place> {
    let l = dot(v, v).sqrt();
    (l > 1e-12).then(|| v.map(|v| v / l))
}

fn normal(t: [Place; 3]) -> Option<Place> {
    unit(cross(sub(t[1], t[0]), sub(t[2], t[0])))
}

fn add_plane(q: &mut Quadric, n: Place, at: Place, weight: f64) {
    let p = [n[0], n[1], n[2], -dot(n, at)];
    let mut k = 0;
    for i in 0..4 {
        for j in i..4 {
            q[k] += weight * p[i] * p[j];
            k += 1;
        }
    }
}

fn error(q: &Quadric, v: Place) -> f64 {
    let p = [v[0], v[1], v[2], 1.];
    let (mut sum, mut k) = (0., 0);
    for i in 0..4 {
        for j in i..4 {
            sum += q[k] * p[i] * p[j] * if i == j { 1. } else { 2. };
            k += 1;
        }
    }
    sum
}

/// Where the error is least, when that is one place.
fn best(q: &Quadric) -> Option<Place> {
    let (a, b, c, d, e, f) = (q[0], q[1], q[2], q[4], q[5], q[7]);
    let det = a * (d * f - e * e) - b * (b * f - e * c) + c * (b * e - d * c);
    if det.abs() < 1e-10 {
        return None;
    }
    let [x, y, z] = [-q[3], -q[6], -q[8]];
    Some(
        [
            x * (d * f - e * e) - b * (y * f - e * z) + c * (y * e - d * z),
            a * (y * f - e * z) - x * (b * f - e * c) + c * (b * z - y * c),
            a * (d * z - y * e) - b * (b * z - y * c) + x * (b * e - d * c),
        ]
        .map(|v| v / det),
    )
}

/// What it costs to make one of two places, and where that one is best.
fn cost(q: &[Quadric], places: &[Place], a: usize, b: usize) -> (f64, Place) {
    let sum: Quadric = std::array::from_fn(|k| q[a][k] + q[b][k]);
    let (pa, pb) = (places[a], places[b]);
    let middle: Place = std::array::from_fn(|k| (pa[k] + pb[k]) / 2.);
    let far = |a, b| dot(sub(a, b), sub(a, b)).sqrt();
    let own = best(&sum).filter(|p| far(*p, middle) < 4. * far(pa, pb) + 1e-9);
    [Some(pa), Some(pb), Some(middle), own]
        .into_iter()
        .flatten()
        .map(|p| (error(&sum, p), p))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .expect("there are three at least")
}

struct Edge {
    cost: f64,
    ends: (usize, usize),
    version: usize,
}

impl PartialEq for Edge {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Edge {}

impl PartialOrd for Edge {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Edge {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cost
            .total_cmp(&other.cost)
            .then(self.ends.cmp(&other.ends))
    }
}

/// The mesh with about `ratio` of its triangles.
pub fn simplify(m: &Mesh, ratio: f32) -> Mesh {
    let target = (m.triangles.len() as f32 * ratio.clamp(0.05, 1.)).round() as usize;
    let target = target.max(4);
    if target >= m.triangles.len() {
        return m.clone();
    }
    let (ids, count) = weld(&m.positions);
    let mut places = vec![[0.; 3]; count];
    for (i, p) in ids.iter().zip(&m.positions) {
        places[*i] = p.map(f64::from);
    }
    let flat = |t: &[usize; 3]| t[0] == t[1] || t[1] == t[2] || t[0] == t[2];
    let mut triangles: Vec<[usize; 3]> = m
        .triangles
        .iter()
        .map(|t| t.map(|i| ids[i as usize]))
        .collect();
    let mut alive: Vec<bool> = triangles.iter().map(|t| !flat(t)).collect();
    let mut faces = vec![HashSet::new(); count];
    let mut q = vec![[0.; 10]; count];
    let mut uses: HashMap<(usize, usize), usize> = HashMap::new();
    let edges = |t: [usize; 3]| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
    let key = |(a, b): (usize, usize)| (a.min(b), a.max(b));
    let living: Vec<usize> = (0..triangles.len()).filter(|t| alive[*t]).collect();
    for &t in &living {
        let tri = triangles[t];
        for v in tri {
            faces[v].insert(t);
        }
        let Some(n) = normal(tri.map(|v| places[v])) else {
            continue;
        };
        for v in tri {
            add_plane(&mut q[v], n, places[tri[0]], 1.);
        }
        for e in edges(tri) {
            *uses.entry(key(e)).or_default() += 1;
        }
    }
    // An open edge has a wall that is heavy to leave.
    for &t in &living {
        let tri = triangles[t];
        let Some(n) = normal(tri.map(|v| places[v])) else {
            continue;
        };
        for (a, b) in edges(tri) {
            if uses[&key((a, b))] == 1
                && let Some(side) = unit(cross(sub(places[b], places[a]), n))
            {
                add_plane(&mut q[a], side, places[a], 1000.);
                add_plane(&mut q[b], side, places[a], 1000.);
            }
        }
    }
    let mut parent: Vec<usize> = (0..count).collect();
    let mut version = vec![0; count];
    let mut heap = BinaryHeap::new();
    for &ends in uses.keys() {
        let cost = cost(&q, &places, ends.0, ends.1).0;
        heap.push(Reverse(Edge {
            cost,
            ends,
            version: 0,
        }));
    }
    let mut left = living.len();
    while left > target {
        let Some(Reverse(e)) = heap.pop() else { break };
        let (a, b) = e.ends;
        if parent[a] != a || parent[b] != b || version[a] + version[b] != e.version {
            continue;
        }
        let at = cost(&q, &places, a, b).1;
        let turns = faces[a].iter().chain(&faces[b]).any(|t| {
            let tri = triangles[*t];
            if !alive[*t] || (tri.contains(&a) && tri.contains(&b)) {
                return false;
            }
            let after = normal(tri.map(|v| if v == a || v == b { at } else { places[v] }));
            normal(tri.map(|v| places[v]))
                .is_some_and(|before| after.is_none_or(|after| dot(before, after) < 0.2))
        });
        if turns {
            continue;
        }
        places[a] = at;
        parent[b] = a;
        for k in 0..10 {
            q[a][k] += q[b][k];
        }
        for t in std::mem::take(&mut faces[b]) {
            if !alive[t] {
                continue;
            }
            for v in &mut triangles[t] {
                if *v == b {
                    *v = a;
                }
            }
            if flat(&triangles[t]) {
                alive[t] = false;
                left -= 1;
            } else {
                faces[a].insert(t);
            }
        }
        version[a] += 1;
        let near: HashSet<usize> = faces[a]
            .iter()
            .filter(|t| alive[**t])
            .flat_map(|t| triangles[*t])
            .filter(|v| *v != a)
            .collect();
        for v in near {
            let ends = key((a, v));
            heap.push(Reverse(Edge {
                cost: cost(&q, &places, ends.0, ends.1).0,
                ends,
                version: version[a] + version[v],
            }));
        }
    }
    let root = |mut v: usize| {
        while parent[v] != v {
            v = parent[v];
        }
        v
    };
    // Every vertex keeps its own normal, texture place and colour, at its place's new one.
    let mut all = m.clone();
    all.fill();
    let (mut out, mut at) = (Mesh::default(), HashMap::new());
    for t in &m.triangles {
        let t = t.map(|i| i as usize);
        if flat(&t.map(|i| root(ids[i]))) {
            continue;
        }
        let corners = t.map(|i| {
            *at.entry(i).or_insert_with(|| {
                all.positions[i] = places[root(ids[i])].map(|v| v as f32);
                out.take(&all, i)
            })
        });
        out.triangles.push(corners);
    }
    out
}
