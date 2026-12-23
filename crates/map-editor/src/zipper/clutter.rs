//! CLUTTER.ZAR: the trees, bushes, grass, rocks and small props a map places outside its scene. Under `Clutter` is a
//! record a model, and under that an `a_clutter` a placement, with `params` and `scale_inverse`. A placement is a
//! matrix, or a quaternion with a position and a scale.

use crate::{
    Res,
    bytes::{f32, put_f32},
    matrix::{Matrix, scale_of},
};

use super::zed::{Tree, Zed};

#[derive(Clone, Debug)]
pub struct Placement {
    pub model: String,
    pub matrix: Matrix,
    quaternion: bool,
    params: usize,
    scale_inverse: Option<usize>,
}

pub fn parse(z: &Zed) -> Vec<Placement> {
    let parents = z.parents();
    let mut out = Vec::new();
    for (i, n) in z.nodes.iter().enumerate() {
        if n.name != "params" || n.data.len() < 64 {
            continue;
        }
        let Some((clutter, model)) = parents[i].and_then(|c| Some((c, parents[c]?))) else {
            continue;
        };
        let f: Matrix = std::array::from_fn(|k| f32(&n.data, k * 4).unwrap_or_default());
        let quaternion = if f[3] == 0. && f[7] == 0. && f[11] == 0. && f[15] == 1. {
            false
        } else if f[4] == 0. && f[5] == 0. && f[6] == 0. && f[7] == 1. && f[11] > 0. {
            true
        } else {
            continue;
        };
        let matrix = if quaternion {
            from_quaternion([f[0], f[1], f[2], f[3]], f[11], [f[8], f[9], f[10]])
        } else {
            f
        };
        if matrix.iter().all(|v| v.is_finite()) {
            out.push(Placement {
                model: z.nodes[model].name.clone(),
                matrix,
                quaternion,
                params: i,
                scale_inverse: z.child(clutter, "scale_inverse"),
            });
        }
    }
    out
}

/// Writes `matrix` into the placement, in the form it is stored in.
pub fn write(z: &mut Zed, p: &Placement, matrix: &Matrix) {
    let scale = scale_of(matrix);
    let d = &mut z.nodes[p.params].data;
    if p.quaternion {
        let q = to_quaternion(matrix, scale);
        let at = [matrix[12], matrix[13], matrix[14], scale];
        for k in 0..4 {
            put_f32(d, k * 4, q[k]);
            put_f32(d, (8 + k) * 4, at[k]);
        }
    } else {
        for (k, v) in matrix.iter().enumerate() {
            put_f32(d, k * 4, *v);
        }
    }
    if let Some(i) = p.scale_inverse.filter(|_| scale > 0.) {
        z.nodes[i].data = (1. / scale).to_le_bytes().to_vec();
    }
}

/// Adds a placement of `model`: a copy of one there is (of the same model when it has any), since what follows the
/// matrix is not understood. Returns its index in [`parse`]'s order.
pub fn add(z: &mut Zed, model: &str, matrix: &Matrix) -> Res<usize> {
    let root = z
        .nodes
        .iter()
        .position(|n| n.name == "Clutter")
        .ok_or("CLUTTER.ZAR has no Clutter record.")?;
    let placed = parse(z);
    let template = placed
        .iter()
        .find(|p| p.model == model)
        .or(placed.first())
        .ok_or("CLUTTER.ZAR places nothing yet, so there is no placement to copy.")?;
    let copy = z.copy(z.parents()[template.params].expect("parsed under an a_clutter"));
    let group = match z.child(root, model) {
        Some(g) => g,
        None => z.append(
            root,
            &Tree {
                name: model.to_owned(),
                data: Vec::new(),
                children: Vec::new(),
            },
        ),
    };
    let at = z.append(group, &copy);
    let end = z.end(at);
    let placed = parse(z);
    let index = placed
        .iter()
        .position(|p| (at..end).contains(&p.params))
        .ok_or("The placement could not be copied.")?;
    write(z, &placed[index], matrix);
    Ok(index)
}

/// Takes a placement out, and its model's record with the last one.
pub fn delete(z: &mut Zed, p: &Placement) {
    let parents = z.parents();
    let clutter = parents[p.params].expect("parsed under an a_clutter");
    let model = parents[clutter].expect("parsed under a model");
    z.remove(clutter);
    if z.nodes[model].children == 0 {
        z.remove(model);
    }
}

fn from_quaternion(q: [f32; 4], s: f32, at: [f32; 3]) -> Matrix {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let [x, y, z, w] = q.map(|v| v / if len > 0. { len } else { 1. });
    [
        (1. - 2. * (y * y + z * z)) * s,
        2. * (x * y + w * z) * s,
        2. * (x * z - w * y) * s,
        0.,
        2. * (x * y - w * z) * s,
        (1. - 2. * (x * x + z * z)) * s,
        2. * (y * z + w * x) * s,
        0.,
        2. * (x * z + w * y) * s,
        2. * (y * z - w * x) * s,
        (1. - 2. * (x * x + y * y)) * s,
        0.,
        at[0],
        at[1],
        at[2],
        1.,
    ]
}

fn to_quaternion(m: &Matrix, scale: f32) -> [f32; 4] {
    let s = if scale > 0. { scale } else { 1. };
    let [m00, m10, m20] = [m[0] / s, m[1] / s, m[2] / s];
    let [m01, m11, m21] = [m[4] / s, m[5] / s, m[6] / s];
    let [m02, m12, m22] = [m[8] / s, m[9] / s, m[10] / s];
    let trace = m00 + m11 + m22;
    if trace > 0. {
        let k = (trace + 1.).sqrt() * 2.;
        [(m21 - m12) / k, (m02 - m20) / k, (m10 - m01) / k, k / 4.]
    } else if m00 > m11 && m00 > m22 {
        let k = (1. + m00 - m11 - m22).sqrt() * 2.;
        [k / 4., (m01 + m10) / k, (m02 + m20) / k, (m21 - m12) / k]
    } else if m11 > m22 {
        let k = (1. + m11 - m00 - m22).sqrt() * 2.;
        [(m01 + m10) / k, k / 4., (m12 + m21) / k, (m02 - m20) / k]
    } else {
        let k = (1. + m22 - m00 - m11).sqrt() * 2.;
        [(m02 + m20) / k, (m12 + m21) / k, k / 4., (m10 - m01) / k]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fixture, matrix::compose};

    #[test]
    fn moves_adds_and_deletes_placements() {
        let mut z = Zed::parse(&fixture::clutter()).unwrap();
        let to = compose([5., 1., -2.], 90., 2.);
        let p = parse(&z)[1].clone();
        write(&mut z, &p, &to);
        assert_eq!(parse(&z)[1].matrix, to);
        assert_eq!(z.nodes[p.scale_inverse.unwrap()].data, 0.5f32.to_le_bytes());

        let i = add(&mut z, "bush", &to).unwrap();
        assert_eq!((parse(&z).len(), parse(&z)[i].model.as_str()), (3, "bush"));
        let bush = parse(&z)[i].clone();
        delete(&mut z, &bush);
        assert_eq!(parse(&z).len(), 2);
        assert!(z.nodes.iter().all(|n| n.name != "bush"));
    }

    #[test]
    fn a_quaternion_placement_stays_one() {
        for yaw in [0., 45., 135., 180., -90.] {
            let m = compose([1., 2., 3.], yaw, 1.5);
            let back = from_quaternion(to_quaternion(&m, 1.5), 1.5, [1., 2., 3.]);
            for (a, b) in m.iter().zip(back) {
                assert!((a - b).abs() < 1e-4, "{yaw}: {m:?} {back:?}");
            }
        }
    }
}
