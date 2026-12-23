//! A made-up disc of Fireteam Bravo 3 for tests: two levels with a ground in two tiles, a crate and a sky, and a
//! character of two bones.

use std::path::{Path, PathBuf};

use crate::{
    bytes::{put, put_f32, put_u32},
    fixture::Folder,
    matrix::{IDENTITY, Matrix},
};

use super::ssg::{INSTANCE, MODEL, PIECE, PLACE, TEXTURE};

type Part = (String, u8, Vec<u8>);

fn write(path: &Path, packed: bool, parts: &[Part]) {
    let (mut table, mut names, mut data) = (Vec::new(), Vec::new(), Vec::new());
    for (name, kind, d) in parts {
        for v in [names.len(), d.len(), data.len()] {
            table.extend((v as u32).to_le_bytes());
        }
        table.extend([*kind, 0, 0, 0]);
        names.extend(name.as_bytes());
        names.push(0);
        data.extend(d);
        data.resize(data.len().next_multiple_of(16), 0);
    }
    let mut out = vec![0; 0x20];
    let size = data.len();
    if packed {
        data = miniz_oxide::deflate::compress_to_vec_zlib(&data, 6);
    }
    for (at, v) in [
        (0, 6),
        (4, packed as usize),
        (8, table.len()),
        (12, names.len()),
        (0x10, size),
        (0x18, data.len()),
    ] {
        put_u32(&mut out, at, v as u32);
    }
    out.extend(table);
    out.extend(names);
    out.extend(data);
    std::fs::write(path, out).unwrap();
}

/// A square of one strip, on the ground or standing. With bones, the first two corners follow both.
fn piece(texture: u32, standing: bool, bones: Option<[u8; 4]>) -> Vec<u8> {
    let kind = if bones.is_some() { 0xC532 } else { 0x0132 };
    let mut d = vec![0; 0x90];
    for (at, v) in [
        (0, texture),
        (0x40, 0x1200_0000 | kind),
        (0x50, 1),
        (0x68, 4),
    ] {
        put_u32(&mut d, at, v);
    }
    put_f32(&mut d, 0x58, 16.);
    put_f32(&mut d, 0x5C, -16.);
    put(&mut d, 0x80, &bones.unwrap_or([0xFF; 4]));
    put_u32(&mut d, 0x8C, 4 << 16 | 4);
    for (i, (x, y)) in [(-1i16, 0i16), (1, 0), (-1, 1), (1, 1)]
        .into_iter()
        .enumerate()
    {
        if bones.is_some() {
            let weights = if i < 2 {
                [0x6000u16, 0x2000, 0, 0]
            } else {
                [0x8000, 0, 0, 0]
            };
            d.extend(weights.iter().flat_map(|w| w.to_le_bytes()));
        }
        // From 0 to 1 of the texture: 16 times as much, less 16.
        let place = [x.max(0), y].map(|v| 0x8000u16 + v as u16 * 0x800);
        d.extend(place.iter().flat_map(|v| v.to_le_bytes()));
        d.extend([0xFF, 0xFF]);
        d.extend(if standing {
            [0, 0, 127, 0]
        } else {
            [0, 127, 0, 0]
        });
        let (x, y) = (x * 32767, y * 32767);
        let place = if standing { [x, y, 0] } else { [x, 0, y] };
        d.extend(place.iter().flat_map(|v| v.to_le_bytes()));
    }
    let bytes = d.len() - 0x90;
    put_u32(&mut d, 0x88, bytes as u32);
    d
}

fn model(scale: f32) -> Vec<u8> {
    let mut d = vec![0; 0x70];
    put_u32(&mut d, 4, 1);
    put_f32(&mut d, 0x4C, scale);
    d
}

/// 16 by 8 pixels of 8 bits: the first row of one colour, the rest of another.
fn texture(number: u32, colors: [[u8; 4]; 2]) -> Vec<u8> {
    let mut d = vec![0; 0x20 + 1024 + 128];
    for (at, v) in [
        (0, number),
        (4, 8 << 16 | 16),
        (0x10, 8 << 24),
        (0x14, 1024 + 128),
        (0x18, 128),
    ] {
        put_u32(&mut d, at, v);
    }
    put(&mut d, 0x20, &colors[0]);
    put(&mut d, 0x24, &colors[1]);
    d[0x420 + 16..].fill(1);
    d
}

fn matrix(at: [f32; 3]) -> Matrix {
    let mut m = IDENTITY;
    m[12..15].copy_from_slice(&at);
    m
}

fn instance(model: &str, at: [f32; 3]) -> Vec<u8> {
    let mut d = super::to_bytes(&matrix(at)).to_vec();
    d.resize(0x50, 0);
    d.extend(model.as_bytes());
    d.push(0);
    d
}

fn place(at: [f32; 3]) -> Vec<u8> {
    let mut d = vec![0; 0x40];
    d.extend(&*super::to_bytes(&matrix(at)));
    d.resize(0xA0, 0);
    d
}

fn part(name: &str, kind: u8, d: Vec<u8>) -> Part {
    (name.to_owned(), kind, d)
}

const SAND: [[u8; 4]; 2] = [[200, 180, 90, 255], [100, 90, 40, 255]];
const LEAF: [[u8; 4]; 2] = [[20, 180, 20, 255], [0, 0, 0, 0]];

fn level(root: &Path, name: &str, width: f32) {
    let dir = root.join("levels").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let save = |end: &str, packed: bool, all: &[Part]| {
        write(&dir.join(format!("{name}{end}")), packed, all);
    };
    let mut shapes = vec![part("sand", TEXTURE, texture(1, SAND))];
    for (name, number, scale) in [
        ("100Ground_Ground", 1, width),
        ("200Ground_Ground", 1, width / 2.),
        ("Crate_Crate", 2, 4.),
        ("Skydome_Sky", 1, width * 4.),
    ] {
        shapes.push(part(
            name,
            PIECE,
            piece(number, name.starts_with('C'), None),
        ));
        shapes.push(part(name, MODEL, model(scale)));
    }
    save(".ssg", true, &shapes);
    save(
        "_vram.ssg",
        false,
        &[part("leaf", TEXTURE, texture(2, LEAF))],
    );
    let things = [
        part("Crate", INSTANCE, instance("Crate_Crate", [10., 0., 5.])),
        part("Crate", INSTANCE, instance("Crate_Crate", [-10., 0., 5.])),
        // The same tile, and one more of it far away.
        part("Tile", INSTANCE, instance("200Ground_Ground", [3., 0., 0.])),
        part(
            "Tile2",
            INSTANCE,
            instance("200Ground_Ground", [width * 2., 0., 0.]),
        ),
        part(
            "AlphaSealControl",
            INSTANCE,
            instance("AlphaSealControl", [0.; 3]),
        ),
    ];
    save("_inst.ssg", false, &things);
    let start = part("AlphaSealControl", PLACE, place([7., 1., 8.]));
    let coll = [
        part("Door01", PLACE, place([1.; 3])),
        start.clone(),
        part("DemoTargetMerc", PLACE, place([9., 1., 2.])),
        part("DemoTargetMerc_Destroyed", PLACE, place([9., 1., 2.])),
    ];
    save("_coll.ssg", true, &coll);
    save("_full.ssg", true, &[part("anim", 0x1D, vec![7; 40]), start]);
}

/// Writes the disc's `PSP_GAME/USRDIR` and answers the folder it is all in.
pub fn write_disc(dir: &Folder) -> PathBuf {
    let disc = dir.0.join("disc");
    let root = disc.join("PSP_GAME").join("USRDIR");
    level(&root, "Cove_multi", 200.);
    level(&root, "Dam_mis", 300.);
    let people = root.join("common").join("characters");
    std::fs::create_dir_all(people.join("skeleton")).unwrap();
    let bone = |up: f32, i: usize, name: &str| {
        let m = matrix([0., -up, 0.]);
        let rows = m
            .chunks(4)
            .map(|r| format!("{} {} {} {}", r[0], r[1], r[2], r[3]));
        let rows = rows.collect::<Vec<_>>().join("\n   ");
        format!("(0 0 0 1)\n(0 {up} 0)\n({rows}) ; {i} ({name})\n")
    };
    let text = format!(
        "(skeleton skelly 2)\n-1 ; parent of 0 (hips) is -1\n0 ; parent of 1 (spinelo) is 0\n{}{}",
        bone(1., 0, "hips"),
        bone(1.5, 1, "spinelo"),
    );
    std::fs::write(people.join("skeleton").join("skelly.skel"), text).unwrap();
    let body = |number: u32| {
        [
            part("cloth", TEXTURE, texture(number, SAND)),
            part("body", PIECE, piece(number, true, Some([0, 1, 0xFF, 0xFF]))),
            part("body", MODEL, model(0.25)),
        ]
    };
    for (i, name) in ["Sandman", "Sandman_H", "Sandman_U", "Alone"]
        .iter()
        .enumerate()
    {
        write(
            &people.join(format!("{name}.ssg")),
            true,
            &body(i as u32 + 10),
        );
    }
    disc
}
