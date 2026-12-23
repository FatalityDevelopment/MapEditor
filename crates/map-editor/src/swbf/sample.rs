//! A made-up disc of Battlefront for tests: a map with a ground of 32 by 32 squares, a crate, a command post with a
//! region and a path, a place for vehicles and a sky, and beside it a file with a soldier and a rifle.

use std::path::PathBuf;

use crate::{
    fixture::Folder,
    matrix::{IDENTITY, Matrix},
};

fn piece(tag: &str, body: impl AsRef<[u8]>) -> Vec<u8> {
    let body = body.as_ref();
    let mut out = tag.as_bytes().to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

fn text(tag: &str, v: &str) -> Vec<u8> {
    piece(tag, format!("{v}\0"))
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn shorts(v: &[u16]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// As they are, in runs of at most 128 units.
fn packed(d: &[u8], unit: usize) -> Vec<u8> {
    let runs = d.chunks(128 * unit);
    runs.flat_map(|r| [&[(r.len() / unit - 1) as u8], r].concat())
        .collect()
}

fn texture(name: &str, color: [u8; 4]) -> Vec<u8> {
    let [r, g, b, a] = color;
    let info = shorts(&[4, 4, 8, 0, 0, 0, 1]);
    let colors = [
        piece("INFO", shorts(&[2])),
        piece("BODY", [0x81, a, b, g, r]),
    ]
    .concat();
    // The first pixel is of the second colour, and all others of the first.
    let pixels = [0x00, 1, 0x80 | 14, 0];
    piece(
        "tex_",
        [
            text("NAME", name),
            piece("INFO", info),
            piece("pal_", colors),
            piece("BODY", pixels),
        ]
        .concat(),
    )
}

/// A square of two metres standing at 0, or with bones the lower half following the first and the upper the second.
fn model(name: &str, texture: &str, bones: bool) -> Vec<u8> {
    let mut info = (bones as u32).to_le_bytes().to_vec();
    info.extend([0; 8]);
    info.extend(floats(&[-1., 0., -1., 1., 2., 1.]));
    let mut parts = vec![
        piece("INFO", [4u32.to_le_bytes(), 4u32.to_le_bytes()].concat()),
        piece("TNAM", [&[0; 4], texture.as_bytes(), &[0]].concat()),
        piece("STRP", shorts(&[0x8000, 0x8001, 2, 3])),
        piece(
            "POSI",
            shorts(&[
                0, 0, 0x7FFF, 0xFFFF, 0, 0x7FFF, 0, 0xFFFF, 0x7FFF, 0xFFFF, 0xFFFF, 0x7FFF,
            ]),
        ),
        piece("NORM", [0u8, 0, 127].repeat(4)),
        piece("TEX0", shorts(&[0, 2048, 2048, 2048, 0, 0, 2048, 0])),
        piece("COL0", [255u8, 0, 255, 255].repeat(4)),
    ];
    if bones {
        parts.push(piece("BMAP", [2, 0, 0, 0, 1, 0]));
        parts.push(piece(
            "BIND",
            [0u8, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0],
        ));
        parts.push(piece("WGHT", [255u8, 0, 0, 0].repeat(4)));
    }
    piece(
        "modl",
        [
            text("NAME", name),
            piece("INFO", info),
            piece("segm", parts.concat()),
        ]
        .concat(),
    )
}

/// The second bone listed is the parent of the first.
fn skeleton(name: &str, bones: [&str; 2], up: [f32; 2]) -> Vec<u8> {
    let turn = [1., 0., 0., 0., 1., 0., 0., 0., 1.];
    let place = up.map(|y| [&turn[..], &[0., y, 0.]].concat()).concat();
    piece(
        "skel",
        [
            text("INFO", name),
            piece("NAME", format!("{}\0{}\0", bones[0], bones[1])),
            piece("PRNT", format!("{}\0\0", bones[1])),
            piece("XFRM", floats(&place)),
        ]
        .concat(),
    )
}

fn at(x: f32, y: f32, z: f32) -> Matrix {
    let mut m = IDENTITY;
    (m[12], m[13], m[14]) = (x, y, z);
    m
}

fn hash(name: &str) -> [u8; 4] {
    let step = |h: u32, b: u8| (h ^ b as u32).wrapping_mul(16_777_619);
    let small = name.to_lowercase();
    small.bytes().fold(2_166_136_261, step).to_le_bytes()
}

fn values(all: &[(&str, &str)]) -> Vec<u8> {
    let of = |(k, v): &(&str, &str)| piece("PROP", [&hash(k), v.as_bytes(), &[0]].concat());
    all.iter().flat_map(of).collect()
}

fn thing(tag: &str, class: &str, name: &str, m: &Matrix, with: &[(&str, &str)]) -> Vec<u8> {
    let mut info = [
        text("TYPE", class),
        text("NAME", name),
        piece("XFRM", super::world::to_bytes(m)),
    ]
    .concat();
    if tag == "regn" {
        info.extend(piece("SIZE", floats(&[3., 4., 3.])));
    }
    piece(tag, [piece("INFO", info), values(with)].concat())
}

fn ground() -> Vec<u8> {
    let n = 32;
    let mut info = floats(&[8., 0.5, 0., 0.]);
    info.extend(shorts(&[n, 8]));
    // Every corner is at 2, and the second block of 16 by 16 four higher.
    let blocks: Vec<u8> = (0..4u8)
        .flat_map(|i| [1, 0, if i == 1 { 8 } else { 0 }, 0, 0, 0, 0, 0])
        .collect();
    let patch = |i: u16| {
        // The first is left out, and the last has one triangle of its own.
        let mut info = shorts(&[(i > 0) as u16, 0, 4, 4, 0]);
        info.extend(((i == 15) as u32).to_le_bytes());
        let mut all = piece("INFO", info);
        if i == 15 {
            all.extend(piece(
                "POSI",
                shorts(&[0, 0, 0, 0xFFFF, 0, 0, 0, 0, 0xFFFF]),
            ));
            all.extend(piece("STRP", shorts(&[0x8000, 0x8001, 2])));
        }
        piece("PTCH", all)
    };
    let mut patches: Vec<u8> = (0..16).flat_map(patch).collect();
    let light = shorts(&[16 | 16 << 5 | 8 << 10; 16 * 81]);
    patches.extend(piece("COLR", packed(&light, 2)));
    piece(
        "tern",
        [
            text("NAME", "dunes"),
            piece("INFO", info),
            piece("HGT8", packed(&[2; 32 * 32], 1)),
            piece("HEXP", blocks),
            piece("LTEX", "sand\0rock\0"),
            piece("SCAL", floats(&[16.])),
            piece("PCHS", patches),
        ]
        .concat(),
    )
}

fn map() -> Vec<u8> {
    let class = |name: &str, base: &str, with: &[(&str, &str)]| {
        piece(
            "entc",
            [text("TYPE", name), text("BASE", base), values(with)].concat(),
        )
    };
    let post = [
        ("Label", "Palace"),
        ("Team", "1"),
        ("CaptureRegion", "cp1_capture"),
        ("SpawnPath", "cp1_spawn"),
    ];
    let path = |name: &str, kind: u16| {
        let points = [[0f32, 1., 2.], [5., 1., 2.], [5., 1., 9.]];
        let points = points.map(|p| [&p[..], &[1., 0., 0., 0.]].concat());
        piece(
            "path",
            [
                text("NAME", name),
                piece("INFO", shorts(&[3, kind, 0])),
                piece("PNTS", floats(&points.concat())),
            ]
            .concat(),
        )
    };
    let world = [
        text("NAME", "dunes1"),
        text("TNAM", "Dunes"),
        thing("inst", "big_crate", "crate1", &at(10., 0., 5.), &[]),
        thing("inst", "big_crate", "", &at(-10., 0., 5.), &[]),
        thing("inst", "com_controlzone", "cp1", &at(20., 2., 0.), &post),
        thing(
            "inst",
            "com_vehicle_spawn",
            "vs1",
            &at(30., 2., 0.),
            &[("ControlZone", "Palace")],
        ),
        thing("regn", "Cylinder", "cp1_capture", &at(20., 2., 0.), &[]),
        thing("regn", "Box", "soundstream1", &at(0., 0., 0.), &[]),
    ];
    let geometry = [
        text("NAME", "crate_geo"),
        text("LOD1", "far"),
        text("LOD0", "crate"),
    ];
    let nested = [vec![0; 8], model("dunes_sky", "sand", false)].concat();
    let all = [
        ground(),
        texture("sand", [200, 180, 90, 255]),
        model("crate", "wood", false),
        piece("gmod", geometry.concat()),
        class("small_crate", "prop", &[("GeometryName", "crate_geo")]),
        class("big_crate", "small_crate", &[]),
        piece("wrld", world.concat()),
        piece("PATH", [path("cp1_spawn", 0), path("edge", 2)].concat()),
        piece("lvl_", nested),
    ];
    piece("ucfb", all.concat())
}

/// Writes the disc's folder, and answers it.
pub fn write(dir: &Folder) -> PathBuf {
    let disc = dir.0.join("battlefront");
    let levels = disc.join("DATA").join("_LVL_PS2");
    for folder in ["TAT", "SIDE", "SOUND"] {
        std::fs::create_dir_all(levels.join(folder)).unwrap();
    }
    std::fs::write(disc.join("SWBFRONT.ELF"), "elf").unwrap();
    std::fs::write(levels.join("TAT").join("TAT1.LVL"), map()).unwrap();
    std::fs::write(levels.join("SOUND").join("TAT.LVL"), map()).unwrap();
    std::fs::write(levels.join("TAT").join("ZIP.LVL"), "PK\x03\x04 no level").unwrap();
    let side = [
        texture("wood", [120, 80, 30, 255]),
        texture("sand", [1, 2, 3, 255]),
        skeleton("rep_inf_clone", ["bone_head", "bone_pelvis"], [0.5, 1.]),
        model("rep_inf_clone", "wood", true),
        skeleton("rep_weap_rifle", ["hp_fire", "bone_root"], [0.25, 0.]),
        model("rep_weap_rifle", "wood", false),
    ];
    let side = piece("ucfb", side.concat());
    std::fs::write(levels.join("SIDE").join("REP.LVL"), side).unwrap();
    disc
}
