//! A made-up disc of San Andreas: a street with boxes and what stands for them far away, a person, a gun, a car, and
//! the player's clothes.

use std::path::PathBuf;

use crate::{
    bytes::{put, put_f32, put_u32},
    fixture::Folder,
    zipper::texture::Form,
};

use super::{
    clothes::OUTFIT,
    files::{
        ATOMIC, BONES, CLUMP, DICTIONARY, EXTENSION, FRAMES, GEOMETRIES, GEOMETRY, MATERIAL,
        MATERIALS, NAME, NATIVE, RASTER, SECTOR, SKIN, SPLITS, STRING, STRUCT, TEXTURE,
    },
    pictures::place,
};

fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn reals(all: &[f32]) -> Vec<u8> {
    all.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn piece(kind: u32, parts: &[Vec<u8>]) -> Vec<u8> {
    let own = parts.concat();
    [words(&[kind, own.len() as u32, 0x1803_FFFF]), own].concat()
}

fn string(s: &str, len: usize) -> Vec<u8> {
    let mut d = s.as_bytes().to_vec();
    d.resize(len.max(s.len()), 0);
    d
}

/// The corners of a wall, in the game's space.
const WALL: [[f32; 3]; 4] = [[-1., 0., 0.], [1., 0., 0.], [-1., 0., 2.], [1., 0., 2.]];

/// The same as people have it, whose space has Y up.
const STANDING: [[f32; 3]; 4] = [[-1., 0., 0.], [1., 0., 0.], [-1., 2., 0.], [1., 2., 0.]];

/// A frame: its name, the one it is under, its place, and its bone.
pub struct Frame(pub &'static str, pub i32, pub [f32; 3], pub Option<i32>);

fn frames(all: &[Frame]) -> Vec<u8> {
    let mut head = words(&[all.len() as u32]);
    for f in all {
        // The first bone turns the game's space into that of people.
        head.extend(reals(&match f.3 {
            Some(0) => [-1., 0., 0., 0., 0., 1., 0., 1., 0.],
            _ => [1., 0., 0., 0., 1., 0., 0., 0., 1.],
        }));
        head.extend(reals(&f.2));
        head.extend(words(&[f.1 as u32, 0]));
    }
    let mut parts = vec![piece(STRUCT, &[head])];
    let bones: Vec<i32> = all.iter().filter_map(|f| f.3).collect();
    for f in all {
        let mut own = Vec::new();
        if let Some(id) = f.3 {
            let mut d = words(&[0x100, id as u32, 0]);
            if id == 0 {
                put_u32(&mut d, 8, bones.len() as u32);
                d.extend(words(&[0, 36]));
                for (i, b) in bones.iter().enumerate() {
                    d.extend(words(&[*b as u32, i as u32, 0]));
                }
            }
            own.push(piece(BONES, &[d]));
        }
        own.push(piece(NAME, &[string(f.0, 0)]));
        parts.push(piece(EXTENSION, &own));
    }
    piece(FRAMES, &parts)
}

fn material(color: [u8; 4], texture: Option<&str>) -> Vec<u8> {
    let mut head = words(&[0]);
    head.extend(color);
    head.extend(words(&[0, texture.is_some() as u32, 0, 0, 0]));
    let mut parts = vec![piece(STRUCT, &[head])];
    if let Some(t) = texture {
        let name = string(t, (t.len() + 1).next_multiple_of(4));
        let own = [
            piece(STRUCT, &[words(&[0x1106])]),
            piece(STRING, &[name]),
            piece(STRING, &[words(&[0])]),
            piece(EXTENSION, &[]),
        ];
        parts.push(piece(TEXTURE, &own));
    }
    parts.push(piece(EXTENSION, &[]));
    piece(MATERIAL, &parts)
}

fn materials(one: Vec<u8>) -> Vec<u8> {
    piece(MATERIALS, &[piece(STRUCT, &[words(&[1, u32::MAX])]), one])
}

/// What brings places at rest into the space of a bone at `at`.
fn rest(at: [f32; 3]) -> Vec<u8> {
    let mut m = [0.; 16];
    (m[0], m[6], m[9]) = (-1., 1., 1.);
    (m[12], m[13], m[14]) = (at[0], -at[2], -at[1]);
    reals(&m)
}

/// A wall as the console draws it, worn on bones at `bones` when there are some: the lower half on the first, the upper
/// on the last.
fn native(material: Vec<u8>, bones: &[[f32; 3]]) -> Vec<u8> {
    let flags = 0x0101_000Du32;
    let mut head = words(&[flags, 2, 4, 1]);
    head.extend(reals(&[0., 0., 1., 1.5]));
    head.extend(words(&[1, 1]));
    let command = |what: u32, count: u32, to: u32| (what << 24 | count << 16 | to).to_le_bytes();
    let mut d = Vec::new();
    d.extend(command(0x04, 0, 4));
    d.extend(command(0x6D, 4, 0x8000));
    let corners = if bones.is_empty() { WALL } else { STANDING };
    for (i, p) in corners.iter().enumerate() {
        let end = if i < 2 { 0x8000u16 } else { 0 };
        for v in p {
            d.extend(((v * 1024.) as i16).to_le_bytes());
        }
        d.extend(end.to_le_bytes());
    }
    d.extend(command(0x65, 4, 0x8001));
    for uv in [[0i16, 4096], [4096, 4096], [0, 0], [4096, 0]] {
        d.extend(uv.iter().flat_map(|v| v.to_le_bytes()));
    }
    if bones.is_empty() {
        // By day and by night.
        d.extend(command(0x6D, 4, 0xC002));
        for _ in 0..4 {
            d.extend(
                [255u16, 128, 0, 255]
                    .iter()
                    .flat_map(|day| (day | 7 << 8).to_le_bytes()),
            );
        }
    } else {
        d.extend(command(0x6E, 4, 0xC002));
        d.extend([255; 16]);
        d.extend(command(0x6E, 4, 0x8003));
        d.extend([0, 0, 129, 0].repeat(4));
        d.extend(command(0x6C, 4, 0x8004));
        for i in 0..4 {
            let bone = if i < 2 { 0 } else { bones.len() as u32 - 1 };
            d.extend(words(&[1f32.to_bits() & !0x3FF | (bone + 1) << 2, 0, 0, 0]));
        }
    }
    d.extend(command(0x14, 0, 0));
    d.resize(d.len().next_multiple_of(16), 0);
    let mut chain = words(&[1 << 28 | (d.len() / 16) as u32, 0, 0, 0]);
    chain.extend(d);
    chain.extend(words(&[7 << 28, 0, 0, 0]));
    let mut data = words(&[STRUCT, 0, 0x1803_FFFF, 4]);
    data.extend(words(&[chain.len() as u32, 0]));
    data.extend(chain);
    let mut more = vec![
        piece(SPLITS, &[words(&[1, 1, 4, 4, 0])]),
        piece(NATIVE, &[data]),
    ];
    if !bones.is_empty() {
        let mut own = words(&[4, 0]);
        (own[4], own[5]) = (bones.len() as u8, bones.len() as u8);
        own.extend(0..bones.len() as u8);
        own.extend(bones.iter().flat_map(|b| rest(*b)));
        more.push(piece(SKIN, &[piece(STRUCT, &[own])]));
    }
    let parts = [
        piece(STRUCT, &[head]),
        materials(material),
        piece(EXTENSION, &more),
    ];
    piece(GEOMETRY, &parts)
}

/// The same with plain lists, as the clothes are.
fn plain(bones: &[[f32; 3]]) -> Vec<u8> {
    let mut head = words(&[0x0001_0074, 2, 4, 1]);
    head.extend(reals(&[0., 1., 1., 1., 0., 0., 1., 0.]));
    for t in [[1u16, 0, 0, 2], [2, 1, 0, 3]] {
        head.extend(t.iter().flat_map(|v| v.to_le_bytes()));
    }
    head.extend(reals(&[0., 0., 1., 1.5]));
    head.extend(words(&[1, 1]));
    head.extend(reals(STANDING.as_flattened()));
    head.extend(reals(&[0., 0., -1.].repeat(4)));
    let count = bones.len() as u8;
    let mut skin = vec![count, count, 1, 0];
    skin.extend(0..count);
    skin.extend([0, 0, 0, 0, 0, 0, 0, 0]);
    skin.extend([count - 1, 0, 0, 0, count - 1, 0, 0, 0]);
    skin.extend(reals(&[1., 0., 0., 0.].repeat(4)));
    skin.extend(bones.iter().flat_map(|b| rest(*b)));
    let parts = [
        piece(STRUCT, &[head]),
        materials(material([255; 4], None)),
        piece(EXTENSION, &[piece(SKIN, &[skin])]),
    ];
    piece(GEOMETRY, &parts)
}

fn clump(all: &[Frame], geometries: &[Vec<u8>], atomics: &[[u32; 2]]) -> Vec<u8> {
    let mut parts = vec![
        piece(STRUCT, &[words(&[atomics.len() as u32, 0, 0])]),
        frames(all),
    ];
    let mut list = vec![piece(STRUCT, &[words(&[geometries.len() as u32])])];
    list.extend(geometries.iter().cloned());
    parts.push(piece(GEOMETRIES, &list));
    for [frame, geometry] in atomics {
        let own = [
            piece(STRUCT, &[words(&[*frame, *geometry, 5, 0])]),
            piece(EXTENSION, &[]),
        ];
        parts.push(piece(ATOMIC, &own));
    }
    parts.push(piece(EXTENSION, &[]));
    piece(CLUMP, &parts)
}

fn thing(name: &'static str) -> Vec<u8> {
    let wall = native(material([255, 255, 255, 255], Some("wall")), &[]);
    clump(&[Frame(name, -1, [0.; 3], None)], &[wall], &[[0, 0]])
}

/// The bones of a person, and where they are.
const PERSON: [Frame; 5] = [
    Frame("person", -1, [0.; 3], None),
    Frame("Root", 0, [0., 1., 0.], Some(0)),
    Frame("Pelvis", 1, [0., 0., 0.], Some(1)),
    Frame("L Toe0", 2, [0., 0., -1.], Some(44)),
    Frame("Head", 2, [0., 0., 0.75], Some(5)),
];
const JOINTS: [[f32; 3]; 4] = [[0., 1., 0.], [0., 1., 0.], [0., 0., 0.], [0., 1.75, 0.]];

fn person() -> Vec<u8> {
    let skin = native(material([255; 4], Some("male")), &JOINTS);
    clump(&PERSON, &[skin], &[[0, 0]])
}

fn car() -> Vec<u8> {
    let all = [
        Frame("landstal", -1, [0.; 3], None),
        Frame("chassis_dummy", 0, [0.; 3], None),
        Frame("chassis", 1, [0., 0., 1.], None),
        Frame("chassis_dam", 1, [0., 0., 1.], None),
        Frame("wheel_rf_dummy", 0, [1., 2., 0.], None),
        Frame("wheel_lf_dummy", 0, [-1., 2., 0.], None),
        Frame("wheel_rb_dummy", 0, [1., -2., 0.], None),
        Frame("wheel_lb_dummy", 0, [-1., -2., 0.], None),
        Frame("wheel", 4, [0.; 3], None),
    ];
    let body = native(material([60, 255, 0, 255], None), &[]);
    let wheel = native(material([255; 4], Some("tyre")), &[]);
    clump(&all, &[body, wheel], &[[2, 0], [3, 0], [8, 1]])
}

fn gun() -> Vec<u8> {
    let all = [
        Frame("colt45", -1, [0.; 3], None),
        Frame("gunflash", 0, [0.5, 0., 0.25], None),
    ];
    let wall = native(material([255; 4], Some("steel")), &[]);
    clump(&all, &[wall], &[[0, 0]])
}

fn packet(registers: &[(u64, u64)], data: &[u8]) -> Vec<u8> {
    let long = |all: &[u64]| -> Vec<u8> { all.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let mut d = long(&[registers.len() as u64 | 1 << 60, 0xE]);
    for (which, v) in registers {
        d.extend(long(&[*v, *which]));
    }
    d.extend(long(&[(data.len() / 16) as u64 | 2 << 58, 0]));
    d.extend(data);
    d
}

/// Textures of 16 by 16 whose green counts the pixels, with a red of their own.
pub fn dictionary(all: &[(&str, u8)]) -> Vec<u8> {
    let mut parts = vec![piece(STRUCT, &[words(&[all.len() as u32])])];
    for (name, red) in all {
        let mut memory = [0; 256];
        for i in 0..256 {
            memory[place(Form::Index8, i % 16, i / 16, 1)] = i as u8;
        }
        let sent = (0..64).flat_map(|i| {
            let at = place(Form::Rgba32, i % 8, i / 8, 1) * 4;
            memory[at..at + 4].to_vec()
        });
        let pixels = packet(&[(0x50, 0), (0x52, 8 | 8 << 32)], &sent.collect::<Vec<_>>());
        let mut colors = vec![0; 1024];
        for i in 0..256usize {
            let at = i & !0x18 | (i & 8) << 1 | (i & 16) >> 1;
            put(&mut colors, at * 4, &[*red, i as u8, 0, 0x80]);
        }
        let colors = packet(&[(0x52, 16 | 16 << 32)], &colors);
        let mut head = vec![0; 64];
        for (k, v) in [
            (0, 16),
            (4, 16),
            (8, 8),
            (48, pixels.len()),
            (52, colors.len()),
        ] {
            put_u32(&mut head, k, v as u32);
        }
        put(&mut head, 16, &(1u64 << 14 | 0x13 << 20).to_le_bytes());
        let raster = [piece(STRUCT, &[head]), piece(STRUCT, &[pixels, colors])];
        let own = [
            piece(STRUCT, &[words(&[0, 0])]),
            piece(STRING, &[string(name, 12)]),
            piece(STRING, &[words(&[0])]),
            piece(STRUCT, &raster),
            piece(EXTENSION, &[]),
        ];
        parts.push(piece(RASTER, &own));
    }
    piece(DICTIONARY, &parts)
}

pub fn archive(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut head = [b"VER2".to_vec(), words(&[files.len() as u32])].concat();
    let mut data = Vec::new();
    let first = (8 + 32 * files.len()).div_ceil(SECTOR);
    for (name, d) in files {
        let at = first + data.len() / SECTOR;
        head.extend(words(&[at as u32, d.len().div_ceil(SECTOR) as u32]));
        head.extend(string(name, 24));
        data.extend(d);
        data.resize(data.len().next_multiple_of(SECTOR), 0);
    }
    head.resize(first * SECTOR, 0);
    head.extend(data);
    head
}

/// Things as numbers: a place, a turn about the way up in its last two numbers, a model, and the row far away. After
/// them is something else.
fn placed(rows: &[([f32; 3], [f32; 2], i32, i32)]) -> Vec<u8> {
    let mut d = vec![0; 76];
    put(&mut d, 0, b"bnry");
    put_u32(&mut d, 4, rows.len() as u32);
    put_u32(&mut d, 28, 76);
    put_u32(&mut d, 60, 76 + 40 * rows.len() as u32);
    for (at, turn, id, far) in rows {
        let mut r = vec![0; 40];
        let all = at.iter().chain(&[0., 0.]).chain(turn);
        all.enumerate()
            .for_each(|(k, v)| put_f32(&mut r, k * 4, *v));
        put_u32(&mut r, 28, *id as u32);
        put_u32(&mut r, 36, *far as u32);
        d.extend(r);
    }
    d.extend(b"cars");
    d
}

/// A clip: the root goes on and up, and the head turns.
fn clips(name: &str) -> Vec<u8> {
    let mut d = [
        b"ANP3".to_vec(),
        words(&[0]),
        string("ped", 24),
        words(&[1]),
    ]
    .concat();
    d.extend(string(name, 24));
    d.extend(words(&[2, 0, 1]));
    let keys = |all: &[&[i16]]| -> Vec<u8> {
        let all = all.iter().flat_map(|k| k.iter());
        all.flat_map(|v| v.to_le_bytes()).collect()
    };
    d.extend(string("Root", 24));
    d.extend(words(&[4, 2, 0]));
    d.extend(keys(&[
        &[0, 0, 0, 4096, 0, 0, 0, 1024],
        &[0, 0, 0, 4096, 60, 2048, 0, 1536],
    ]));
    d.extend(string(" Head", 24));
    d.extend(words(&[3, 2, 5]));
    d.extend(keys(&[&[0, 0, 0, 4096, 0], &[0, 0, 2896, 2896, 60]]));
    d
}

const LAE: &str = "# the street\r\ninst\r\n\
    100, box, 0, 2490, -1680, 10, 0, 0, 0, 1, 1 # home\r\n\
    101, lodbox, 0, 2490, -1680, 10, 0, 0, 0, 1, -1\r\n\
    102, nightbox, 0, 2480, -1680, 10, 0, 0, 0, 1, -1\r\n\
    100, box, 1, 2490, -1680, 1010, 0, 0, 0, 1, -1\r\n\
    101, lodbox, 0, 2500, -1690, 10, 0, 0, 0, 1, -1\r\n\
    end\r\ncull\r\n1, 2, 3\r\nend\r\n";
const COUNTRY: &str = "inst\n100, box, 0, 2900, -1700, 5, 0, 0, 0, 1, 1\n\
    101, lodbox, 0, 2900, -1700, 5, 0, 0, 0, 1, -1\nend\n";
const OBJECTS: &str = "objs\n100, box, boxes, 100, 0\n101, lodbox, lodboxes, 1000, 0\n\
    103, crate, boxes, 100, 0\nend\ntobj\n102, nightbox, boxes, 100, 0, 20, 6\nend\ntxdp\nboxes, shared\nend\n";
const WATER: &str = "processed\n\
    2000 -1800 0 0 0 0 0 2600 -1800 0 0 0 0 0 2000 -1000 0 0 0 0 0 2600 -1000 0 0 0 0 0 1\n\
    9000 9000 0 0 0 0 0 9100 9000 0 0 0 0 0 9000 9100 0 0 0 0 0 1\n";

/// The files of the disc, by their paths.
pub fn files() -> Vec<(&'static str, Vec<u8>)> {
    let quarter = std::f32::consts::FRAC_1_SQRT_2;
    let world = archive(&[
        ("box.dff", thing("box")),
        ("lodbox.dff", thing("lodbox")),
        ("nightbox.dff", thing("nightbox")),
        ("crate.dff", thing("crate")),
        ("male01.dff", person()),
        ("landstal.dff", car()),
        ("colt45.dff", gun()),
        ("boxes.txd", dictionary(&[("own", 9)])),
        ("shared.txd", dictionary(&[("wall", 50)])),
        ("lodboxes.txd", dictionary(&[("other", 1)])),
        ("male01.txd", dictionary(&[("male", 20)])),
        ("landstal.txd", dictionary(&[("seat", 3)])),
        ("colt45.txd", dictionary(&[("steel", 4)])),
        (
            "lae_stream0.ipl",
            placed(&[
                ([2500., -1690., 10.], [0., 1.], 100, 4),
                ([2510., -1690., 10.], [-quarter, quarter], 100, 4),
            ]),
        ),
        ("bikes.ifp", clips("ride")),
    ]);
    let models = ["vest", "jeans", "sneaker", "hands", "head"].map(|n| format!("{n}.dff"));
    let mut wardrobe: Vec<(&str, Vec<u8>)> = models
        .iter()
        .map(|n| (n.as_str(), clump(&PERSON, &[plain(&JOINTS)], &[[0, 0]])))
        .collect();
    let mut names: Vec<(String, Vec<u8>)> = Vec::new();
    let all = OUTFIT.iter().flat_map(|o| o.1).flat_map(|t| t.split('+'));
    for (i, t) in all.enumerate() {
        let (d, t) = t.split_once('/').expect("a dictionary and a name");
        if !names.iter().any(|n| n.0 == format!("{d}.txd")) {
            names.push((format!("{d}.txd"), dictionary(&[(t, 100 + i as u8)])));
        }
    }
    wardrobe.extend(names.iter().map(|(n, d)| (n.as_str(), d.clone())));
    let text = |s: &str| s.as_bytes().to_vec();
    vec![
        ("MODELS/GTA3.IMG", world.clone()),
        ("MODELS/GTA3_1.IMG", world),
        ("MODELS/PLAYER.IMG", archive(&wardrobe)),
        ("MODELS/PARTICLE.TXD", dictionary(&[("waterclear256", 5)])),
        ("MODELS/GENERIC/VEHICLE.TXD", dictionary(&[("tyre", 6)])),
        ("ANIM/PED.IFP", clips("walk")),
        ("DATA/MAPS/LA/LAE.IDE", text(OBJECTS)),
        ("DATA/MAPS/LA/LAE.IPL", text(LAE)),
        ("DATA/MAPS/COUNTRY/COUNTRYN.IPL", text(COUNTRY)),
        (
            "DATA/PEDS.IDE",
            text("peds\n7, male01, male01, CIVMALE\nend\n"),
        ),
        (
            "DATA/DEFAULT.IDE",
            text("weap\n346, colt45, colt45, colt45, 1, 50, 0\nend\n"),
        ),
        (
            "DATA/VEHICLES.IDE",
            text(
                "cars\n400, landstal, landstal, car, L, L, null, ignore, 10, 0, 0, -1, 0.5, 0.75\nend\n",
            ),
        ),
        (
            "DATA/CARCOLS.DAT",
            text("col\n0,0,0\n10,20,30\nend\ncar\nlandstal, 1,0\nend\n"),
        ),
        ("DATA/WATER.DAT", text(WATER)),
        (
            "DATA/SHOPPING.DAT",
            text("section clothes\ntype x\nvest vest vest 0\nend\n"),
        ),
        ("DATA/CLOTHES.DAT", text("rule\nend\n")),
    ]
}

pub fn write(dir: &Folder) -> PathBuf {
    let root = dir.0.join("disc");
    for (name, d) in files() {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(path, d).expect("a file");
    }
    root
}
