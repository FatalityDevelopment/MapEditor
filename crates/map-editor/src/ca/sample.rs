//! A made-up location of Combined Assault for tests: an island with a floor, a crate on it and a tree strewn over it
//! twice, a character, a weapon and a mission. And a small map of Fireteam Bravo 2.

use std::path::{Path, PathBuf};

use crate::{
    bytes::{put, put_f32, put_u32},
    convert::to_ca,
    fixture::Folder,
    matrix::{Matrix, compose},
    zipper::{package::Package, zdb::Archive},
};

use super::{
    names::hash,
    package::archive_name,
    writer::{Block, NewNode, Writer, material},
};

fn tag(name: &str) -> u32 {
    crate::bytes::u32(name.as_bytes(), 0).unwrap()
}

/// A register for a texture of 4 by 4 pixels of 32 bits.
const TEX0: u64 = 1 << 14 | 2 << 26 | 2 << 30;

/// A square on the ground, or standing: `half` to each side.
fn square(half: f32, up: bool) -> Vec<u8> {
    let mut d = vec![0; 0x50 + 4 * 16 + 8 + 2 * 4];
    for (at, v) in [(0, 0x0100_0101), (4, 0x6C04_8000), (0x30, 4), (0x34, 2)] {
        put_u32(&mut d, at, v);
    }
    put_f32(&mut d, 0x44, half / 16.);
    for (i, (x, y)) in [(-1, -1), (1, -1), (1, 1), (-1, 1)].into_iter().enumerate() {
        let (x, y) = (x * 256i16, y * 256i16);
        let place = if up { [x, y + 256, 0] } else { [x, 0, y] };
        let normal = if up { [0, 0, 32767] } else { [0, 32767, 0] };
        let all = [
            place[0],
            place[1],
            place[2],
            normal[0],
            x * 8,
            y * 8,
            normal[1],
            normal[2],
        ];
        for (k, v) in all.iter().enumerate() {
            put(&mut d, 0x50 + i * 16 + k * 2, &v.to_le_bytes());
        }
    }
    let at = 0x50 + 4 * 16 + 8;
    put(&mut d, at, &[0, 6, 3, 0, 0, 9, 6, 0]);
    d.resize(d.len().next_multiple_of(16), 0);
    d
}

fn drawn(w: &mut Writer, half: f32, up: bool, texture: usize) -> usize {
    let block = |kind, data| Block {
        kind,
        data,
        before: [0; 2],
    };
    let chain = vec![block(6, material(TEX0)), block(2, square(half, up))];
    w.object([0.; 3], &[chain], &[texture])
}

/// An island: the ground, a crate that is moved under a group, and a tree in two places.
pub fn island() -> Vec<u8> {
    let mut w = Writer::default();
    let color = |c: [u8; 4]| [c; 16].concat();
    let ground = w.texture(hash("ground.tif"), TEX0, &color([90, 120, 60, 128]), 0);
    let wood = w.texture(hash("wood.tif"), TEX0 | 1, &color([120, 80, 40, 128]), 0);
    let mut root = NewNode::new(hash("worldmodel"));
    root.objects = vec![drawn(&mut w, 400., false, ground)];
    let mut group = NewNode::new(hash("group"));
    group.local = compose([100., 0., 0.], 90., 1.);
    let mut one = NewNode::new(hash("crate"));
    one.local = compose([10., 0., 0.], 0., 1.);
    one.objects = vec![drawn(&mut w, 4., true, wood)];
    group.children.push(one);
    root.children.push(group);
    let mut last = NewNode::new(hash("fence"));
    last.objects = vec![drawn(&mut w, 8., true, wood)];
    root.children.push(last);
    let world = w.model(&root);
    for (k, v) in [-500., -10., -500., 500., 100., 500.]
        .into_iter()
        .enumerate()
    {
        put_f32(&mut w.data, world + 0xB0 + k * 4, v);
    }
    let mut tree = NewNode::new(hash("tree"));
    tree.objects = vec![drawn(&mut w, 6., true, wood)];
    let tree = w.model(&tree);
    let first = w.room(3 * 0x70);
    // The third is put away, far from the island.
    for (i, x) in [20., 40., 9000.].into_iter().enumerate() {
        let r = first + i * 0x70;
        let m: Matrix = compose([x, 1., 5.], 0., 1.);
        if i == 0 {
            m.iter()
                .enumerate()
                .for_each(|(k, v)| put_f32(&mut w.data, r + k * 4, *v));
            w.put(r + 0x4C, 0x8001);
        } else {
            for (k, v) in [
                (0, 0.),
                (0xC, 1.),
                (0x20, x),
                (0x24, 1.),
                (0x28, 5.),
                (0x2C, 2.),
            ] {
                put_f32(&mut w.data, r + k, v);
            }
            w.put(r + 0x4C, 0x8083);
        }
        w.put(r + 0x60, tree as u32);
        w.put(r + 0x68, 0xBF80_0000);
        w.put(r + 0x6C, 0xBF80_0000);
    }
    let v = w.room(16);
    for (k, at) in [first, first + 3 * 0x70].into_iter().enumerate() {
        w.put(v + k * 4, at as u32);
    }
    w.finish(hash("isle_a.src"))
}

/// `mission.rdr`: a zone from -500 with two points, squad slots and an objective.
pub fn mission() -> Vec<u8> {
    let mut d = vec![0u8; 0x48];
    fn add(d: &mut Vec<u8>, all: &[u32]) -> usize {
        let at = d.len();
        all.iter().for_each(|v| d.extend(v.to_le_bytes()));
        at
    }
    let vector = |d: &mut Vec<u8>, at: usize, begin: usize| {
        let end = d.len() as u32;
        put_u32(d, at, begin as u32);
        put_u32(d, at + 4, end);
        put_u32(d, at + 8, end);
    };
    let f = f32::to_bits;
    let at = add(
        &mut d,
        &[0, 0, f(-500.), 0, f(-500.), f(500.), f(50.), f(500.)],
    );
    vector(&mut d, 0x28, at);
    let at = add(&mut d, &[hash("isle_a.src"), 0, 1, 0, 0, 0]);
    vector(&mut d, 0x38, at);
    let root = add(&mut d, &[1, 0, 0, 0, 0, 0]);
    put_u32(&mut d, 0, root as u32);
    let zone = add(&mut d, &[0; 0x74 / 4]);
    put_u32(&mut d, root + 0x14, zone as u32);
    let cell = |x: u32, z: u32| x << 6 | z << 19;
    let begin = d.len();
    for (name, place, y) in [
        ("s_Able1", cell(10, 20), 12.5),
        ("guard1", cell(50, 50), 3.),
    ] {
        let at = add(&mut d, &[place, f(y), 0, 0, 0, 0, 0x7C16_0000]);
        put(&mut d, at + 8, name.as_bytes());
    }
    vector(&mut d, zone + 0x20, begin);
    let at = add(&mut d, &[cell(3, 7), 6 | 10 << 16, 0, 0, 0, 0, 0, 0]);
    put(&mut d, at + 16, b"sObj_Rescue");
    vector(&mut d, zone + 0x50, at);
    let begin = d.len();
    for i in 0..4 {
        add(&mut d, &[cell(10 + i, 20), i << 24 | 3, 0xAABB_CCDD]);
    }
    vector(&mut d, zone + 0x64, begin);
    d
}

/// The island's `AIMi`: 100 by 100 cells of 10 from -500.
pub fn grid() -> Vec<u8> {
    let mut d = vec![0; 0x70];
    put_u32(&mut d, 0, 1);
    put_u32(&mut d, 4, hash("isle_a.src"));
    put_u32(&mut d, 12, 0x10);
    for (k, v) in [-500., 0., -500., 500., 100., 500.].into_iter().enumerate() {
        put_f32(&mut d, 0x10 + k * 4, v);
    }
    put_u32(&mut d, 0x28, 100);
    put_u32(&mut d, 0x2C, 100);
    put_f32(&mut d, 0x30, 10.);
    put_f32(&mut d, 0x34, 10.);
    d
}

const RIFLE: u32 = 0x57D8_3981;

/// `vehicles.rdr`: the player at a point, and a car with a place of its own.
fn actors() -> Vec<u8> {
    let mut d = vec![0; 0x14 + 2 * 0x1EC];
    let end = d.len() as u32;
    put_u32(&mut d, 0, 0x14);
    put_u32(&mut d, 4, end);
    let mut row = |at: usize, name: &str, kind: u32, group: u32| {
        put(&mut d, at, name.as_bytes());
        put_u32(&mut d, at + 0x40, kind);
        put_u32(&mut d, at + 0x54, group);
        put_u32(&mut d, at + 0x58, 1);
    };
    row(0x14, "player", 0x9B29, 1);
    row(0x14 + 0x1EC, "car1", hash("prop_box"), 2);
    put(&mut d, 0x14 + 0x20, b"_15020_SPECTER_OCN_MSG");
    put(&mut d, 0x14 + 0x5C, b"s_Able1");
    put_u32(&mut d, 0x14 + 0x5C + 28, 5);
    let at = 0x14 + 0x1EC + 0x5C;
    for (k, v) in [(0x10, 30.), (0x14, 2.), (0x18, -40.)] {
        put_f32(&mut d, at + k, v);
    }
    put_u32(&mut d, at + 28, 4);
    d
}

fn people() -> Vec<u8> {
    let mut d = vec![0; 0x20 + 0x440 + 4];
    let list = 0x20 + 0x440;
    for (at, v) in [
        (8, 0x10),
        (12, 0x14),
        (0x10, 0x20),
        (0x20, 0x9B29),
        (0x24, hash("guard")),
        (0x20 + 0x224, list as u32),
        (0x20 + 0x228, list as u32 + 4),
        (list, RIFLE),
    ] {
        put_u32(&mut d, at, v);
    }
    put(&mut d, 0x20 + 0x404, b"DEFENSE FORCE");
    d
}

fn header() -> Vec<u8> {
    let mut d = vec![0; 0x100];
    for (at, v) in [
        (0x20, 1),
        (0x24, 0x70),
        (0x74, 0x90),
        (0x30, 2),
        (0x34, 0x60),
        (0x60, RIFLE),
        (0x64, RIFLE),
        (0x4C, 1),
        (0x50, 0x68),
        (0x68, 0x6C44_8E95),
    ] {
        put_u32(&mut d, at, v);
    }
    put(&mut d, 0x90, b"_37531_Infiltrate_UI_MSG");
    d
}

fn weapons() -> Vec<u8> {
    let mut d = vec![0; 0x100];
    put_u32(&mut d, 0x40, RIFLE);
    put_u32(&mut d, 0x4C, hash("ak47"));
    put(&mut d, 0x84, b"ASSAULT RIFLE: AG-94");
    put(&mut d, 0xA4, b"_15564_Areplacement_OCN_MSG");
    d
}

/// The library and the clips of a model of the SOCOM II fixture.
fn of_socom2(dir: &Folder, model: &str, name: &str, clips: &[String]) -> Archive {
    let path = dir.people();
    let p = Package::open(&path).unwrap();
    let m = p.models().iter().find(|m| m.name == model);
    let made = to_ca::export(&p, m.unwrap(), name, clips).unwrap();
    std::fs::remove_file(path).unwrap();
    Archive::parse(&made.data).unwrap()
}

/// Writes the location WHARF's archive, and `GLOBAL.ZDB` beside it. The archive's path.
pub fn write(dir: &Folder) -> PathBuf {
    let run = dir.0.join("RUN");
    std::fs::create_dir_all(&run).unwrap();
    let mut global = Archive::new_type1(6);
    global.add_resource("locations", b"\0RUN\\WHARF\\\0".to_vec(), tag("MSNl"), 1);
    global.add_resource("weapons", weapons(), tag("WEAP"), 1);
    std::fs::write(run.join("GLOBAL.ZDB"), global.to_bytes()).unwrap();

    let guard = of_socom2(dir, "MESH_man", "guard", &["walk".into()]);
    let gun = of_socom2(dir, "crate", "ak47", &[]);
    let mut common = Archive::new_type1(6);
    for e in &guard.entries {
        if e.path != "names" {
            common.add_resource(&e.path, e.data().to_vec(), e.tag, e.version);
        }
    }
    let library = gun.entries[0].data().to_vec();
    common.add_resource("weap_ak47.rdr", library.clone(), tag("ASST"), 29);
    common.add_resource("prop_box.rdr", library, tag("ASST"), 29);
    common.add_resource("isle_a.src", island(), tag("ISLE"), 60);
    common.add_resource("isle_a.src", grid(), tag("AIMi"), 54);
    let mut own = Archive::new_type1(6);
    for (name, data, kind) in [
        ("mission.rdr", mission(), "AIMm"),
        ("vehicles.rdr", actors(), "MSNv"),
        ("character.rdr", people(), "CHAR"),
        ("SP422", header(), "MISN"),
        ("mission.rdr", valves(), "VALV"),
    ] {
        own.add_resource(name, data, tag(kind), 1);
    }
    let mut online = Archive::new_type1(6);
    online.add_resource("mission.rdr", mission(), tag("AIMm"), 1);
    let mut all = Archive::new_type2();
    all.add(r"RUN\WHARF\COMMON.ZDB", common.to_bytes());
    all.add(r"RUN\WHARF\MP7DEM.ZDB", online.to_bytes());
    all.add(r"RUN\WHARF\SP422.ZDB", own.to_bytes());
    let path = run.join(archive_name("WHARF"));
    std::fs::write(&path, all.to_bytes()).unwrap();
    path
}

fn valves() -> Vec<u8> {
    let mut d = vec![0; 8];
    put_u32(&mut d, 0, 0x6C44_8E95);
    put_u32(&mut d, 4, 0x0301_000F);
    d
}

/// A library of the PSP's: a ground nothing places, and a rock that is placed twice.
fn psp_island() -> Vec<u8> {
    let mut w = Writer::default();
    let texture = |w: &mut Writer, name: &str, color: u16| {
        let at = w.room(0x40 + 16 * 8);
        for (k, v) in [
            (0x08, hash(name)),
            (0x0C, 0x40),
            (0x10, 2),
            (0x14, 8 << 16 | 8),
            (0x18, 8),
        ] {
            w.put(at + k, v);
        }
        for i in 0..64 {
            put(&mut w.data, at + 0x40 + i * 2, &color.to_le_bytes());
        }
        at
    };
    let textures = [
        texture(&mut w, "ground", 0xF0F0),
        texture(&mut w, "rock", 0xF00F),
    ];
    // Positions and texture places as numbers of 4 bytes, two triangles of 6 vertices.
    let mut object = |half: f32, texture: &str| {
        const BATCH: usize = 0x80;
        let list = BATCH + 0x140;
        let first = list + 4 * 4;
        let at = w.room(first + 6 * 20);
        w.put(at, 0x0094_5EA4);
        w.put(at + 8, hash(texture));
        w.put(at + 0x70, 1);
        let b = at + BATCH;
        w.put(b + 0x74, hash(texture));
        w.put(b + 0xE0, (first - BATCH) as u32);
        w.put(b + 0xE8, (list - BATCH) as u32);
        for (k, v) in [0x1200_0183, 0x0400_0000 | 3 << 16 | 6, 0x0B00_0000]
            .into_iter()
            .enumerate()
        {
            w.put(at + list + k * 4, v);
        }
        let corners = [
            (-1., -1.),
            (1., 1.),
            (1., -1.),
            (-1., -1.),
            (-1., 1.),
            (1., 1.),
        ];
        for (i, (x, z)) in corners.into_iter().enumerate() {
            let v = at + first + i * 20;
            for (k, n) in [(x + 1.) / 2., (z + 1.) / 2., x * half, 0., z * half]
                .into_iter()
                .enumerate()
            {
                put_f32(&mut w.data, v + k * 4, n);
            }
        }
        at
    };
    let (ground, rock) = (object(300., "ground"), object(3., "rock"));
    let world = w.model(&NewNode::new(hash("world")));
    for (k, v) in [-300., -10., -300., 300., 50., 300.]
        .into_iter()
        .enumerate()
    {
        put_f32(&mut w.data, world + 0xB4 + k * 4, v);
    }
    for x in [10., 60.] {
        let r = w.room(0x60);
        let m = compose([x, 0., 8.], 0., 1.);
        m.iter()
            .enumerate()
            .for_each(|(k, v)| put_f32(&mut w.data, r + k * 4, *v));
        for (k, v) in [
            (0x40, rock as u32),
            (0x48, u32::MAX),
            (0x50, 7),
            (0x54, hash("rock")),
        ] {
            w.put(r + k, v);
        }
    }
    w.list([ground, rock], textures);
    w.finish(hash("isle_a.src"))
}

/// Writes a map's folder of Fireteam Bravo 2; its path.
pub fn write_psp(dir: &Folder) -> PathBuf {
    let map = dir.0.join("RUN").join("DESERT_SP1");
    std::fs::create_dir_all(&map).unwrap();
    let save = |path: &Path, all: Vec<(&str, Vec<u8>, &str, u32)>| {
        let mut a = Archive::new_type1(7);
        for (name, data, kind, version) in all {
            a.add_resource(name, data, tag(kind), version);
        }
        std::fs::write(path, a.to_bytes()).unwrap();
    };
    save(
        &map.join("M1.ZDB"),
        vec![
            ("isle_a.src", psp_island(), "ISLE", 71),
            ("isle_a.src", grid(), "AIMi", 54),
            ("mission.rdr", mission(), "AIMm", 51),
        ],
    );
    // The same island again, which is read once.
    save(
        &map.join("V.ZDB"),
        vec![("isle_a.src", psp_island(), "ISLE", 71)],
    );
    map
}
