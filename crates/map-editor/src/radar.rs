//! The map from above with what is on it: the round radar of the page, which turns with the view.

use serde_json::Value;

use crate::{
    actions,
    render::{self, Camera, Light, View},
    scene::{Layer, Scene},
    zipper::{mission, package::Package, points::Kind},
};

/// How far the radar reaches from its middle to its edge.
pub const RANGES: [f32; 8] = [150., 300., 500., 800., 1200., 1800., 2700., 4000.];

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

#[derive(Clone, PartialEq, Debug)]
pub struct Blip {
    pub mark: Mark,
    pub x: f32,
    pub z: f32,
    pub color: u32,
    pub label: String,
    /// Kept at the edge when it is farther off.
    pub pinned: bool,
}

/// A picture of the map from above, and the world's room it takes: from its left, right, top and bottom.
pub struct Plan {
    size: [usize; 2],
    rgb: Vec<[u8; 3]>,
    place: [f32; 4],
}

impl Plan {
    /// The game's own picture where it is known where that goes, else the map drawn from above.
    pub fn of(p: &Package, scene: &Scene) -> Self {
        Self::own(p).unwrap_or_else(|| Self::drawn(scene))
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
        Some(Self {
            size: [w * 2, h],
            rgb,
            place,
        })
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
                background: [16, 24, 20].into(),
                hidden: vec![Layer::Sky, Layer::Points, Layer::Collision],
                light: Light::Unlit,
                ..View::default()
            },
        );
        let rgb = frame.bgra.as_chunks::<4>().0;
        Self {
            size: frame.size,
            // As if it were on the game's green screen, so that the marks stand out.
            rgb: rgb
                .iter()
                .map(|p| {
                    let grey = (p[0] as u32 + 2 * p[1] as u32 + p[2] as u32) / 4;
                    [grey * 6 / 10, grey * 8 / 10 + 12, grey * 6 / 10].map(|v| v as u8)
                })
                .collect(),
            place: [low[0], plan[0], low[2], plan[2]],
        }
    }

    fn at(&self, x: f32, z: f32) -> Option<[u8; 3]> {
        let [left, right, top, bottom] = self.place;
        let u = (x - left) / (right - left) * self.size[0] as f32;
        let v = (z - top) / (bottom - top) * self.size[1] as f32;
        (u >= 0. && v >= 0. && u < self.size[0] as f32 && v < self.size[1] as f32)
            .then(|| self.rgb[v as usize * self.size[0] + u as usize])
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
        let (mark, color) = match p.kind {
            Kind::Waypoint => (Mark::Waypoint, 0x8fb8ff),
            Kind::Start => {
                let color = match p.team {
                    1 => 0x7fb8ff,
                    2 => 0xff8a7a,
                    _ => 0xc8c8c8,
                };
                (Mark::Start, color)
            }
            _ => continue,
        };
        out.push(Blip {
            mark,
            x: p.x,
            z: p.z,
            color,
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
    for (kind, label, [x, _, z], _) in action_marks(acts) {
        out.push(Blip {
            mark: Mark::Action,
            x,
            z,
            color: kind.color(),
            label,
            pinned: false,
        });
    }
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

/// Where a place is on the radar, from its middle, in pixels.
fn on_radar(x: f32, z: f32, center: [f32; 2], yaw: f32, scale: f32) -> [f32; 2] {
    let (dx, dz) = ((x - center[0]) * scale, (z - center[1]) * scale);
    let (s, c) = yaw.to_radians().sin_cos();
    [dx * c - dz * s, dx * s + dz * c]
}

/// The place in the world under a pixel of the radar, counted from its middle.
pub fn to_world([px, py]: [f32; 2], center: [f32; 2], yaw: f32, scale: f32) -> [f32; 2] {
    let (s, c) = yaw.to_radians().sin_cos();
    [
        center[0] + (px * c + py * s) / scale,
        center[1] + (py * c - px * s) / scale,
    ]
}

/// The radar, `side` pixels wide, with the way the camera looks up. Blue, green, red and alpha.
pub fn draw(plan: &Plan, blips: &[Blip], camera: &Camera, range: f32, side: usize) -> Vec<u8> {
    let radius = side as f32 / 2.;
    let scale = radius / range;
    let center = [camera.eye[0], camera.eye[2]];
    let mut out = vec![0u8; side * side * 4];
    let mut put = |x: f32, y: f32, c: [u8; 3], alpha: u8| {
        let (px, py) = ((x + radius) as i32, (y + radius) as i32);
        if px >= 0 && py >= 0 && px < side as i32 && py < side as i32 {
            let at = (py as usize * side + px as usize) * 4;
            out[at..at + 4].copy_from_slice(&[c[2], c[1], c[0], alpha]);
        }
    };
    for y in 0..side {
        for x in 0..side {
            let p = [x as f32 + 0.5 - radius, y as f32 + 0.5 - radius];
            let far = p[0].hypot(p[1]);
            if far > radius {
                continue;
            }
            let [wx, wz] = to_world(p, center, camera.yaw, scale);
            let color = if far > radius - 2. {
                [90, 130, 100]
            } else {
                plan.at(wx, wz).unwrap_or([16, 24, 20])
            };
            put(p[0], p[1], color, 235);
        }
    }
    let part = side as f32 / 200.;
    for b in blips {
        let [mut x, mut y] = on_radar(b.x, b.z, center, camera.yaw, scale);
        let (far, edge) = (x.hypot(y), radius - 7. * part);
        if far > edge {
            if !b.pinned {
                continue;
            }
            (x, y) = (x / far * edge, y / far * edge);
        }
        let color = [(b.color >> 16) as u8, (b.color >> 8) as u8, b.color as u8];
        let r = part
            * if matches!(b.mark, Mark::Start | Mark::Action) {
                2.5
            } else {
                4.
            };
        let reach = r.ceil() as i32 + 1;
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let (dx, dy) = (dx as f32, dy as f32);
                // How far out of its shape: a diamond for what is to be done, else a dot.
                let out = match b.mark {
                    Mark::Objective | Mark::Waypoint => dx.abs() + dy.abs() - r,
                    _ => dx.hypot(dy) - r,
                };
                if out <= 0. {
                    put(x + dx, y + dy, color, 255);
                } else if out <= 1. {
                    put(x + dx, y + dy, [0; 3], 255);
                }
            }
        }
    }
    // The view itself: an arrow in the middle.
    for i in 0..(12. * part) as i32 {
        let half = i as f32 * 0.45;
        let y = i as f32 - 6. * part;
        for x in -(half as i32)..=half as i32 {
            put(x as f32, y, [255; 3], 255);
        }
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
        let plan = Plan::of(&p, &s);
        assert!(plan.at(0., 0.).is_some() && plan.at(5000., 0.).is_none());
        let camera = Camera {
            yaw: 90.,
            ..Camera::default()
        };
        // Looking along -X: what is there is up.
        let [x, y] = on_radar(-100., 0., [0., 0.], 90., 1.);
        assert!(x.abs() < 1e-3 && (y + 100.).abs() < 1e-3);
        let [x, z] = to_world([x, y], [0., 0.], 90., 1.);
        assert!((x + 100.).abs() < 1e-3 && z.abs() < 1e-3);
        let picture = draw(&plan, &all, &camera, 300., 200);
        assert_eq!((picture.len(), picture[3]), (200 * 200 * 4, 0));
    }
}
