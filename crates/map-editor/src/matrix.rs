//! Column-major 4x4 matrices (the translation in 12 to 14), as every game's files here store them.

pub type Matrix = [f32; 16];
pub type Vec3 = [f32; 3];

pub const IDENTITY: Matrix = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// `a` after `b`: a point is moved by `b`, then by `a`.
pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut o = [0.; 16];
    for row in 0..4 {
        for col in 0..4 {
            o[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    o
}

pub fn apply(m: &Matrix, p: Vec3) -> Vec3 {
    let [x, y, z] = p;
    [
        x * m[0] + y * m[4] + z * m[8] + m[12],
        x * m[1] + y * m[5] + z * m[9] + m[13],
        x * m[2] + y * m[6] + z * m[10] + m[14],
    ]
}

/// A direction: turned and scaled, not moved.
pub fn apply_direction(m: &Matrix, p: Vec3) -> Vec3 {
    let [x, y, z] = p;
    [
        x * m[0] + y * m[4] + z * m[8],
        x * m[1] + y * m[5] + z * m[9],
        x * m[2] + y * m[6] + z * m[10],
    ]
}

/// A uniform scale, a turn about Y in degrees, and a position.
pub fn compose(position: Vec3, yaw: f32, scale: f32) -> Matrix {
    let r = yaw * std::f32::consts::PI / 180.;
    let (c, s) = (r.cos() * scale, r.sin() * scale);
    let [x, y, z] = position;
    [c, 0., -s, 0., 0., scale, 0., 0., s, 0., c, 0., x, y, z, 1.]
}

pub fn position_of(m: &Matrix) -> Vec3 {
    [m[12], m[13], m[14]]
}

fn length(m: &Matrix, at: usize) -> f32 {
    (m[at] * m[at] + m[at + 1] * m[at + 1] + m[at + 2] * m[at + 2]).sqrt()
}

/// The length of the X axis: the scale, when it is uniform.
pub fn scale_of(m: &Matrix) -> f32 {
    length(m, 0)
}

/// The turn about Y in degrees, read from the X axis.
pub fn yaw_of(m: &Matrix) -> f32 {
    (-m[2]).atan2(m[0]) * 180. / std::f32::consts::PI
}

/// A turn about a direction (its length is 1), counter-clockwise seen from its tip.
pub fn turn(axis: Vec3, degrees: f32) -> Matrix {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let [x, y, z] = axis;
    let t = 1. - cos;
    [
        t * x * x + cos,
        t * x * y + sin * z,
        t * x * z - sin * y,
        0.,
        t * x * y - sin * z,
        t * y * y + cos,
        t * y * z + sin * x,
        0.,
        t * x * z + sin * y,
        t * y * z - sin * x,
        t * z * z + cos,
        0.,
        0.,
        0.,
        0.,
        1.,
    ]
}

/// `by` with a place staying where it is.
pub fn about(at: Vec3, by: &Matrix) -> Matrix {
    let to = compose(at, 0., 1.);
    multiply(&to, &multiply(by, &compose(at.map(|v| -v), 0., 1.)))
}

/// The directions of a matrix's axes, each 1 long.
pub fn axes_of(m: &Matrix) -> [Vec3; 3] {
    [0, 4, 8].map(|k| {
        let long = length(m, k).max(f32::MIN_POSITIVE);
        [m[k] / long, m[k + 1] / long, m[k + 2] / long]
    })
}

/// None for a matrix that flattens space.
pub fn inverse(m: &Matrix) -> Option<Matrix> {
    let (a, b, c) = (m[0], m[4], m[8]);
    let (d, e, f) = (m[1], m[5], m[9]);
    let (g, h, i) = (m[2], m[6], m[10]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.is_nan() || det.abs() < 1e-12 {
        return None;
    }
    let inv = 1. / det;
    let mut r = [
        (e * i - f * h) * inv,
        -(d * i - f * g) * inv,
        (d * h - e * g) * inv,
        0.,
        -(b * i - c * h) * inv,
        (a * i - c * g) * inv,
        -(a * h - b * g) * inv,
        0.,
        (b * f - c * e) * inv,
        -(a * f - c * d) * inv,
        (a * e - b * d) * inv,
        0.,
        0.,
        0.,
        0.,
        1.,
    ];
    let t = apply(&r, position_of(m));
    (r[12], r[13], r[14]) = (-t[0], -t[1], -t[2]);
    Some(r)
}

/// Whether 16 floats of a file can be a placement at all: a sane scale, bottom row and position.
pub fn looks_like_transform(m: &Matrix) -> bool {
    m.iter().all(|v| v.is_finite())
        && [0, 4, 8]
            .iter()
            .all(|&at| (0.001..500.).contains(&length(m, at)))
        && [3, 7, 11].iter().all(|&at| m[at].abs() < 0.01)
        && (m[15].abs() - 1.).abs() < 0.25
        && [12, 13, 14].iter().all(|&at| m[at].abs() < 100_000.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_reads_back_and_inverts() {
        let m = compose([10., -5., 3.], 30., 2.);
        assert!((yaw_of(&m) - 30.).abs() < 1e-3 && (scale_of(&m) - 2.).abs() < 1e-5);
        let back = apply(&inverse(&m).unwrap(), apply(&m, [1., 2., 3.]));
        for (a, b) in back.iter().zip([1., 2., 3.]) {
            assert!((a - b).abs() < 1e-4);
        }
        assert!(inverse(&[0.; 16]).is_none());
        assert!(looks_like_transform(&m) && !looks_like_transform(&[0.; 16]));
    }
}
