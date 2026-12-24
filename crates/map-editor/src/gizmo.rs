//! The handles on what is selected: arrows to move it along an axis, squares to move it over a plane, rings to
//! turn it, and sticks to stretch or scale it. They are lines in the world, always as large on the screen.

use crate::{
    matrix::{IDENTITY, Matrix, Vec3, about, turn},
    render::{Camera, Line},
    scene::{dot, sub},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Move,
    Turn,
    Scale,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    /// Along X, Y or Z.
    Axis(usize),
    /// Over the ground, at the height it has.
    Ground,
    /// About X, Y or Z.
    Turn(usize),
    /// In all directions.
    Scale,
    /// Along X, Y or Z.
    Stretch(usize),
}

/// Where the handles are and which ways they go.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Frame {
    pub at: Vec3,
    pub axes: [Vec3; 3],
}

impl Frame {
    pub fn world(at: Vec3) -> Self {
        Self { at, axes: AXES }
    }
}

/// What the thing under the handles can do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Free,
    /// It has one scale, for all directions.
    Even,
    /// It stays on the floor, as points do.
    Flat,
}

/// What a drag keeps to.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Steps {
    /// In units; 0 for none.
    pub grid: f32,
    /// In degrees; 0 for none.
    pub angle: f32,
    /// In times the size; 0 for none.
    pub scale: f32,
}

/// In pixels.
const SIZE: f32 = 90.;
const REACH: f32 = 8.;
const COLORS: [[u8; 3]; 3] = [[0xE5, 0x4B, 0x4B], [0x6C, 0xC2, 0x4A], [0x4B, 0x8B, 0xE5]];
const WHITE: [u8; 3] = [0xF0, 0xF0, 0xF0];
const ACTIVE: [u8; 3] = [0xFF, 0xD2, 0x3E];
const AXES: [Vec3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

pub struct Gizmo {
    tool: Tool,
    frame: Frame,
    /// How long an arrow is in the world.
    length: f32,
    kind: Kind,
}

fn along(at: Vec3, by: &[(Vec3, f32)]) -> Vec3 {
    std::array::from_fn(|k| at[k] + by.iter().map(|(v, n)| v[k] * n).sum::<f32>())
}

impl Gizmo {
    /// None while what it is on is behind the camera.
    pub fn new(
        tool: Tool,
        camera: &Camera,
        size: [usize; 2],
        frame: Frame,
        kind: Kind,
    ) -> Option<Self> {
        if tool == Tool::Select || (kind == Kind::Flat && tool != Tool::Move) {
            return None;
        }
        let [.., far] = camera.project(frame.at, size)?;
        let pixel = 2. * far * (camera.fov.to_radians() / 2.).tan() / size[1].max(1) as f32;
        Some(Self {
            tool,
            frame,
            length: pixel * SIZE,
            kind,
        })
    }

    /// How long an arrow is in the world.
    pub fn length(&self) -> f32 {
        self.length
    }

    fn handles(&self) -> Vec<(Handle, [u8; 3], Vec<Vec3>)> {
        let (l, axes, at) = (self.length, self.frame.axes, self.frame.at);
        // An arrow for a move, a bar at the end of a stick for a scale.
        let stick = |i: usize, barb: f32| {
            let side = axes[(i + 1) % 3];
            let tip = along(at, &[(axes[i], l)]);
            let end = |s: f32| along(at, &[(axes[i], l * barb), (side, l * s)]);
            vec![at, tip, end(0.06), end(-0.06), tip]
        };
        match self.tool {
            Tool::Select => Vec::new(),
            Tool::Move => {
                let mut out: Vec<_> = (0..3)
                    .filter(|i| *i != 1 || self.kind != Kind::Flat)
                    .map(|i| (Handle::Axis(i), COLORS[i], stick(i, 0.86)))
                    .collect();
                let square = [
                    (0.12, 0.12),
                    (0.34, 0.12),
                    (0.34, 0.34),
                    (0.12, 0.34),
                    (0.12, 0.12),
                ];
                let square = square.map(|(x, z)| along(at, &[(AXES[0], x * l), (AXES[2], z * l)]));
                out.push((Handle::Ground, WHITE, square.to_vec()));
                out
            }
            Tool::Turn => (0..3)
                .map(|i| {
                    let (u, v) = (axes[(i + 1) % 3], axes[(i + 2) % 3]);
                    let ring = (0..=48)
                        .map(|n| {
                            let a = n as f32 / 48. * std::f32::consts::TAU;
                            along(at, &[(u, a.cos() * l), (v, a.sin() * l)])
                        })
                        .collect();
                    (Handle::Turn(i), COLORS[i], ring)
                })
                .collect(),
            Tool::Scale => {
                let mut out = Vec::new();
                if self.kind == Kind::Free {
                    out.extend((0..3).map(|i| (Handle::Stretch(i), COLORS[i], stick(i, 1.))));
                }
                let far = if out.is_empty() { 1. } else { 0.45 };
                let ways = axes.map(|a| (a, far * l * 0.577));
                let tip = along(at, &ways);
                let side = |s: f32| along(tip, &[(axes[0], l * s), (axes[2], -l * s)]);
                out.push((Handle::Scale, WHITE, vec![at, tip, side(0.08), side(-0.08)]));
                out
            }
        }
    }

    pub fn lines(&self, active: Option<Handle>) -> Vec<Line> {
        let mut out = Vec::new();
        for (handle, color, points) in self.handles() {
            for p in points.windows(2) {
                out.push(Line {
                    from: p[0],
                    to: p[1],
                    color: if active == Some(handle) {
                        ACTIVE
                    } else {
                        color
                    },
                    width: 3.,
                    on_top: true,
                });
            }
        }
        out
    }

    /// The handle at a pixel: the nearest within reach. Inside the square is on it.
    pub fn hit(&self, camera: &Camera, size: [usize; 2], x: f32, y: f32) -> Option<Handle> {
        let mut best: Option<(f32, Handle)> = None;
        for (handle, _, points) in self.handles() {
            let on_screen: Vec<[f32; 2]> = points
                .iter()
                .filter_map(|p| camera.project(*p, size).map(|[x, y, _]| [x, y]))
                .collect();
            let mut near = on_screen
                .windows(2)
                .map(|w| distance([x, y], w[0], w[1]))
                .fold(f32::MAX, f32::min);
            if handle == Handle::Ground && inside(&on_screen, [x, y]) {
                near = 0.;
            }
            if near <= REACH && best.is_none_or(|(b, _)| near < b) {
                best = Some((near, handle));
            }
        }
        best.map(|(_, h)| h)
    }
}

fn distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let long = d[0] * d[0] + d[1] * d[1];
    let t = if long > 0. {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / long).clamp(0., 1.)
    } else {
        0.
    };
    (p[0] - a[0] - d[0] * t).hypot(p[1] - a[1] - d[1] * t)
}

/// Whether a corner list, whose last is its first, goes round a point.
fn inside(corners: &[[f32; 2]], p: [f32; 2]) -> bool {
    let side = |w: &[[f32; 2]]| {
        (w[1][0] - w[0][0]) * (p[1] - w[0][1]) - (w[1][1] - w[0][1]) * (p[0] - w[0][0]) > 0.
    };
    let mut sides = corners.windows(2).map(side);
    sides
        .next()
        .is_some_and(|first| corners.len() > 3 && sides.all(|s| s == first))
}

/// Where a ray meets the level at `height`; none when it goes along it or away, or meets it too far off to be meant.
pub fn on_ground(camera: &Camera, size: [usize; 2], [x, y]: [f32; 2], height: f32) -> Option<Vec3> {
    let ray = camera.ray(x, y, size);
    let t = (height - camera.eye[1]) / ray[1];
    (t.is_finite() && t > 0. && t < 20_000.).then(|| along(camera.eye, &[(ray, t)]))
}

/// How far along an axis the ray through a pixel comes nearest to it.
fn along_axis(
    camera: &Camera,
    size: [usize; 2],
    [x, y]: [f32; 2],
    at: Vec3,
    axis: Vec3,
) -> Option<f32> {
    let ray = camera.ray(x, y, size);
    let to = sub(at, camera.eye);
    let (rr, ra) = (dot(ray, ray), dot(ray, axis));
    let d = rr - ra * ra;
    // Looking along the axis nothing can be told.
    (d > rr * 1e-3).then(|| (ra * dot(ray, to) - rr * dot(axis, to)) / d)
}

/// The angle of the ray through a pixel round an axis, in degrees.
fn angle_at(camera: &Camera, size: [usize; 2], p: [f32; 2], f: &Frame, i: usize) -> Option<f32> {
    let ray = camera.ray(p[0], p[1], size);
    let t = dot(sub(f.at, camera.eye), f.axes[i]) / dot(ray, f.axes[i]);
    if !(t.is_finite() && t > 0. && t < 200_000.) {
        return None;
    }
    let d = sub(along(camera.eye, &[(ray, t)]), f.at);
    let (u, v) = (f.axes[(i + 1) % 3], f.axes[(i + 2) % 3]);
    Some(dot(d, v).atan2(dot(d, u)).to_degrees())
}

/// How things change, in the world, when a handle is dragged from a pixel to another: each is moved by it from where
/// it was.
pub fn drag(
    handle: Handle,
    camera: &Camera,
    size: [usize; 2],
    frame: &Frame,
    from: [f32; 2],
    to: [f32; 2],
    steps: Steps,
) -> Matrix {
    let at = frame.at;
    let stepped = |v: f32, by: f32| if by > 0. { (v / by).round() * by } else { v };
    let mut m = IDENTITY;
    match handle {
        Handle::Axis(i) => {
            let axis = frame.axes[i];
            let far = |p| along_axis(camera, size, p, at, axis);
            if let (Some(a), Some(b)) = (far(from), far(to)) {
                // Along the world's axes it is the place that keeps to the grid.
                let start = if axis == AXES[i] { at[i] } else { 0. };
                let by = stepped(start + b - a, steps.grid) - start;
                m[12..15].copy_from_slice(&axis.map(|v| v * by));
            }
        }
        Handle::Ground => {
            let place = |p| on_ground(camera, size, p, at[1]);
            if let (Some(a), Some(b)) = (place(from), place(to)) {
                for k in [0, 2] {
                    m[12 + k] = stepped(at[k] + b[k] - a[k], steps.grid) - at[k];
                }
            }
        }
        Handle::Turn(i) => {
            let angle = |p| angle_at(camera, size, p, frame, i);
            if let (Some(a), Some(b)) = (angle(from), angle(to)) {
                let by = (b - a + 540.).rem_euclid(360.) - 180.;
                m = about(at, &turn(frame.axes[i], stepped(by, steps.angle)));
            }
        }
        Handle::Scale | Handle::Stretch(_) => {
            let by = ((from[1] - to[1] + to[0] - from[0]) / 150.).exp();
            // Never to nothing.
            let by = stepped(by, steps.scale).max(steps.scale);
            // Along a direction n: 1 + (by - 1) n nT.
            let ways: &[usize] = match &handle {
                Handle::Stretch(i) => std::slice::from_ref(i),
                _ => &[0, 1, 2],
            };
            for i in ways {
                let n = frame.axes[*i];
                for row in 0..3 {
                    for col in 0..3 {
                        m[col * 4 + row] += (by - 1.) * n[row] * n[col];
                    }
                }
            }
            m = about(at, &m);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix::{compose, multiply, position_of, scale_of, yaw_of};

    const VIEW: [usize; 2] = [800, 600];

    fn camera() -> Camera {
        Camera {
            eye: [0., 20., 30.],
            yaw: 0.,
            pitch: -35.,
            fov: 60.,
        }
    }

    fn at(p: Vec3) -> [f32; 2] {
        let [x, y, _] = camera().project(p, VIEW).unwrap();
        [x, y]
    }

    #[test]
    fn a_thing_follows_the_mouse() {
        let start = compose([2., 1., 3.], 0., 1.);
        let go = |handle, from: Vec3, to: Vec3| {
            let f = Frame::world([2., 1., 3.]);
            let by = drag(
                handle,
                &camera(),
                VIEW,
                &f,
                at(from),
                at(to),
                Steps::default(),
            );
            multiply(&by, &start)
        };
        let near = |a: Vec3, b: Vec3| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.02);
        for i in 0..3 {
            let (mut from, mut to) = ([2., 1., 3.], [2., 1., 3.]);
            from[i] += 1.;
            to[i] += 4.;
            let mut wanted = [2., 1., 3.];
            wanted[i] += 3.;
            let m = go(Handle::Axis(i), from, to);
            assert!(near(position_of(&m), wanted), "{i}: {m:?}");
        }
        let m = go(Handle::Ground, [2., 1., 3.], [-4., 1., 8.]);
        assert!(near(position_of(&m), [-4., 1., 8.]));
        // From +X to -Z is a quarter to the left.
        let m = go(Handle::Turn(1), [5., 1., 3.], [2., 1., 0.]);
        assert!((yaw_of(&m) - 90.).abs() < 0.1 && near(position_of(&m), [2., 1., 3.]));
        let f = Frame::world([2., 1., 3.]);
        let pull = |handle| {
            let by = drag(
                handle,
                &camera(),
                VIEW,
                &f,
                [0., 0.],
                [150., 0.],
                Steps::default(),
            );
            multiply(&by, &start)
        };
        let m = pull(Handle::Scale);
        assert!((scale_of(&m) - std::f32::consts::E).abs() < 1e-3);
        let m = pull(Handle::Stretch(2));
        assert!((m[10] - std::f32::consts::E).abs() < 1e-3 && (m[0], m[5]) == (1., 1.));
        assert!(near(position_of(&m), [2., 1., 3.]));
        let steps = Steps {
            grid: 4.,
            angle: 45.,
            scale: 0.25,
        };
        let by = |to| {
            let m = drag(Handle::Scale, &camera(), VIEW, &f, [0.; 2], to, steps);
            scale_of(&m)
        };
        assert!((by([40., 0.]) - 1.25).abs() < 1e-4 && (by([-900., 0.]) - 0.25).abs() < 1e-4);
        let stepped = |handle, from, to| drag(handle, &camera(), VIEW, &f, at(from), at(to), steps);
        let m = stepped(Handle::Axis(0), [2., 1., 3.], [6.5, 1., 3.]);
        assert!(near(position_of(&multiply(&m, &start)), [8., 1., 3.]));
        let m = stepped(Handle::Turn(1), [5., 1., 3.], [3., 1., 0.]);
        assert!((yaw_of(&m) - 90.).abs() < 0.1);
    }

    #[test]
    fn handles_are_found_where_they_are_drawn() {
        let on = Frame::world([2., 1., 3.]);
        let g = Gizmo::new(Tool::Move, &camera(), VIEW, on, Kind::Free).unwrap();
        let find = |p: Vec3| {
            let [x, y] = at(p);
            g.hit(&camera(), VIEW, x, y)
        };
        let l = g.length;
        assert_eq!(find([2. + l * 0.7, 1., 3.]), Some(Handle::Axis(0)));
        assert_eq!(find([2., 1. + l * 0.7, 3.]), Some(Handle::Axis(1)));
        assert_eq!(
            find([2. + l * 0.23, 1., 3. + l * 0.23]),
            Some(Handle::Ground)
        );
        assert_eq!(find([2. - l, 1., 3. - l]), None);
        let flat = Gizmo::new(Tool::Move, &camera(), VIEW, on, Kind::Flat).unwrap();
        assert!(flat.lines(None).len() < g.lines(None).len());
        assert!(Gizmo::new(Tool::Turn, &camera(), VIEW, on, Kind::Flat).is_none());
    }
}
