//! A small map made here, with nothing from a game: a floor, two crates placed on it, two trees in the clutter, a
//! start and a waypoint.

use std::path::{Path, PathBuf};

use crate::{
    bytes::{put, put_f32, put_u32, u32},
    matrix::{Matrix, Vec3, compose},
    zipper::{
        character, effects, motion,
        rdr::build::{T, build},
        zdb::Archive,
        zed::Zed,
    },
};

fn nparams(at: Vec3) -> Vec<u8> {
    floats(
        &[compose(at, 0., 1.).as_slice(), &[-1., 0., -1., 1., 2., 1.]].concat(),
        96,
    )
}

fn floats(values: &[f32], len: usize) -> Vec<u8> {
    let mut d = vec![0; len];
    for (i, v) in values.iter().enumerate() {
        put_f32(&mut d, i * 4, *v);
    }
    d
}

fn node(z: &mut Zed, name: &str, at: Vec3, parts: u32) {
    z.push(name, vec![], parts + 1);
    z.push("nparams", nparams(at), 0);
}

fn visuals(z: &mut Zed) {
    z.push("visuals", vec![], 1);
    z.push("vis", vec![], 1);
    z.push("vparams", vec![0; 16], 0);
}

/// A level square that is solid.
fn face(z: &mut Zed, y: f32, half: f32) {
    z.push("di", vec![], 2);
    z.push(
        "params",
        vec![0, 0, 0, 0, 3, 0, 0, 0, 0x13, 0x64, 0, 0x44],
        0,
    );
    let corners = [[-1., 1.], [1., 1.], [1., -1.], [-1., -1.]];
    let points: Vec<f32> = corners
        .into_iter()
        .flat_map(|[x, z]| [x * half, y, z * half, 0.])
        .collect();
    z.push("points", floats(&points, 64), 0);
}

pub fn geo() -> Vec<u8> {
    let mut z = Zed::default();
    z.push("models", vec![], 3);
    node(&mut z, "crate", [0.; 3], 3);
    visuals(&mut z);
    z.push("di", vec![], 1);
    face(&mut z, 2., 1.);
    z.push("children", vec![], 1);
    node(&mut z, "firepoint", [0., 1., 1.], 0);
    node(&mut z, "tree", [0.; 3], 1);
    visuals(&mut z);
    node(&mut z, "worldmodel", [0.; 3], 3);
    visuals(&mut z);
    z.push("di", vec![], 1);
    face(&mut z, 0., 100.);
    z.push("children", vec![], 2);
    for (name, at) in [("crate_1", [10., 0., 20.]), ("crate_2", [-30., 0., 5.])] {
        node(&mut z, name, at, 1);
        z.push("model_name", b"crate\0\0\0".to_vec(), 0);
    }
    z.root_value = 1;
    z.to_bytes()
}

/// A box from the ground up, as one batch and the chain that draws it.
fn model(half: f32, height: f32, texture: &str) -> Vec<u8> {
    const FACES: [[[f32; 3]; 4]; 6] = [
        [[-1., 0., -1.], [1., 0., -1.], [1., 0., 1.], [-1., 0., 1.]],
        [[-1., 1., 1.], [1., 1., 1.], [1., 1., -1.], [-1., 1., -1.]],
        [[-1., 0., 1.], [1., 0., 1.], [1., 1., 1.], [-1., 1., 1.]],
        [[1., 0., -1.], [-1., 0., -1.], [-1., 1., -1.], [1., 1., -1.]],
        [[1., 0., 1.], [1., 0., -1.], [1., 1., -1.], [1., 1., 1.]],
        [[-1., 0., -1.], [-1., 0., 1.], [-1., 1., 1.], [-1., 1., -1.]],
    ];
    let mut batch = vec![0; 0x50];
    for (at, v) in [
        (0, 0x0100_0101),
        (4, 0x6C04_8000),
        (8, 0x8000),
        (0x30, 24),
        (0x34, 12),
    ] {
        put_u32(&mut batch, at, v);
    }
    put_f32(&mut batch, 0x44, 1.);
    put(&mut batch, 0x48, &[3, 2, 0, 1]);
    for corners in FACES {
        for (i, [x, y, z]) in corners.into_iter().enumerate() {
            let uv = [[0, 0], [4096, 0], [4096, 4096], [0, 4096]][i];
            let p = [x * half, y * height, z * half].map(|v| (v * 16.) as i16);
            for v in [p[0], p[1], p[2], 0, uv[0], uv[1], 0, 0] {
                batch.extend(v.to_le_bytes());
            }
        }
    }
    batch.extend([0; 8]);
    for f in 0..6 {
        for t in [[0, 1, 2], [0, 2, 3]] {
            batch.extend(t.map(|v| (f * 4 + v) * 3));
            batch.push(3);
        }
    }
    batch.resize(batch.len().next_multiple_of(16), 0);

    let mut d = vec![0; 32];
    put(&mut d, 0, texture.as_bytes());
    let colors = d.len();
    d.extend([0x80; 24 * 4]);
    let geometry = d.len();
    let len = batch.len();
    d.extend(batch);
    let chain = d.len();
    d.resize(chain + 16 * 4, 0);
    put_u32(&mut d, chain, 3);
    for (i, (kind, at, len)) in [(6, 0, 32), (4, colors, 96), (2, geometry, len)]
        .into_iter()
        .enumerate()
    {
        let tag = chain + 16 + i * 16;
        put_u32(&mut d, tag, kind << 16 | (len / 16) as u32);
        put_u32(&mut d, tag + 4, at as u32);
    }
    d
}

pub fn models() -> Vec<u8> {
    let mut z = Zed::default();
    for (name, half, height) in [
        ("crate", 1., 2.),
        ("tree", 0.5, 8.),
        ("worldmodel", 100., -1.),
    ] {
        let d = model(half, height, "wood.tif");
        let chain = (d.len() - 64) as u32;
        z.push(name, d, 1);
        z.push("N0_0", chain.to_le_bytes().to_vec(), 0);
    }
    z.root_value = 3;
    z.to_bytes()
}

pub fn textures() -> Vec<u8> {
    let mut d = vec![0; 0x20];
    put(&mut d, 0, &[4, 0, 4, 0, 16]);
    put(&mut d, 0x0C, &[8, 6, 0, 0x13]);
    d.extend([1; 4]);
    d.extend([2; 12]);
    let tail = d.len();
    d.resize(tail + 0x80, 0);
    // TEX0: 8-bit pixels, 4 by 4, palette 7.
    put_u32(&mut d, tail + 16, 0x13 << 20 | 2 << 26 | 2 << 30);
    put_u32(&mut d, tail + 20, 7 << 5);
    put_u32(&mut d, tail + 24, 6);
    let mut z = Zed::default();
    z.push("wood.tif", vec![], 1);
    z.push("texdat", d, 0);
    z.root_value = 1;
    z.to_bytes()
}

pub fn palettes() -> Vec<u8> {
    let mut d = vec![0; 1024];
    put(&mut d, 4, &[60, 60, 60, 0x80]);
    put(&mut d, 8, &[200, 100, 50, 0x80]);
    let mut z = Zed::default();
    z.push("texpal_7", vec![], 1);
    z.push("buf", d, 0);
    z.root_value = 1;
    z.to_bytes()
}

pub fn clutter() -> Vec<u8> {
    let mut z = Zed::default();
    z.push("Clutter", vec![], 1);
    z.push("tree", vec![], 2);
    for at in [[1., 0., 2.], [3., 0., 4.]] {
        let m: Matrix = compose(at, 0., 1.);
        z.push("a_clutter", vec![], 2);
        z.push("params", floats(&m, 96), 0);
        z.push("scale_inverse", 1f32.to_le_bytes().to_vec(), 0);
    }
    z.root_value = 1;
    z.to_bytes()
}

/// One AI map of 100 by 100 cells, 10 to a side, and the two points.
pub fn aimaps() -> Vec<u8> {
    let mut d = vec![0; 0x200];
    put_u32(&mut d, 4, 1);
    put_u32(&mut d, 0x28, 0x17);
    for (at, v) in [(0x10, 1000.), (0x18, 1000.), (0x24, 10.), (0x28, 10.)] {
        put_f32(&mut d, 0x28 + at, v);
    }
    put_u32(&mut d, 0x28 + 0x1C, 100);
    put_u32(&mut d, 0x28 + 0x20, 100);
    put(&mut d, 0x28 + 0x38, b"Main Map");
    put_u32(&mut d, 0x100, 2);
    let points = [("Alpha1", 1, 2, 3, 4), ("Bravo1", 2, 1, 5, 6)];
    for (i, (name, team, kind, x, z)) in points.into_iter().enumerate() {
        let at = 0x108 + i * 24;
        put(&mut d, at, name.as_bytes());
        put(&mut d, at + 16, &[team, kind]);
        put_u32(&mut d, at + 20, x << 6 | z << 19);
    }
    d
}

/// The mission: an action on a crate and one on what is not there, an objective and a guard.
pub fn mission() -> Vec<u8> {
    use T::{F, I, L, S};
    let field = |name, values| L(vec![S(name), L(values)]);
    let action = |node| {
        L(vec![
            S("node"),
            L(vec![S(node)]),
            S("range"),
            L(vec![I(40)]),
            S("one_shot"),
            L(vec![]),
        ])
    };
    let actions = field("actions", vec![action("crate_1"), action("door_9")]);
    let objectives = field(
        "HUD_OBJECTIVES",
        vec![L(vec![
            field("NAME", vec![S("_FIND_")]),
            field("LOCATION", vec![F(10.), F(20.)]),
        ])],
    );
    let guard = L(vec![
        field("name", vec![S("guard1")]),
        field("character", vec![S("guard")]),
        L(vec![S("setup"), L(vec![L(vec![S("Alpha1"), I(1)])])]),
        field("team", vec![I(2)]),
        L(vec![S("ai_params"), L(vec![field("sight", vec![F(80.)])])]),
    ]);
    let mut z = Zed::default();
    for (name, table) in [
        ("actions.rdr", vec![actions]),
        ("hudobjectives.rdr", vec![objectives]),
        ("vehicles.rdr", vec![L(vec![guard])]),
    ] {
        z.push(name, build(table).to_bytes(), 0);
        z.root_value += 1;
    }
    z.to_bytes()
}

pub fn texts() -> Vec<u8> {
    use T::{L, S};
    let text = L(vec![
        S("MSG_ID"),
        L(vec![S("_FIND_")]),
        S("LOCALIZED"),
        L(vec![S("Find the crate")]),
    ]);
    let mut z = Zed::default();
    z.push("tst_loc.rdr", build(vec![text]).to_bytes(), 0);
    z.root_value = 1;
    z.to_bytes()
}

pub fn files() -> [(&'static str, Vec<u8>); 8] {
    [
        ("AIMAPS.MPS", aimaps()),
        ("CLUTTER.ZAR", clutter()),
        ("READERM.ZAR", mission()),
        ("TSTLOC.ZAR", texts()),
        ("TST_GEO.ZED", geo()),
        ("TST_MDL.ZED", models()),
        ("TST_PAL.ZED", palettes()),
        ("TST_TXR.ZED", textures()),
    ]
}

/// The files of a character: its mesh, its bones, the texture and colours it draws with, a clip and an effect.
pub fn people() -> [(&'static str, Vec<u8>); 6] {
    let mut bones = Zed::default();
    bones.push("models", vec![], 1);
    fn bone(z: &mut Zed, i: usize) {
        let (name, id, _, at) = character::sample::BONES[i];
        let under: Vec<usize> = (0..4)
            .filter(|c| character::sample::BONES[*c].2 == Some(i))
            .collect();
        let parts = [id >= 0, !under.is_empty()];
        node(z, name, at, parts.iter().filter(|p| **p).count() as u32);
        if id >= 0 {
            z.push("visuals", vec![], 1);
            z.push("vis", vec![], 2);
            z.push("vparams", vec![0; 16], 0);
            z.push("matrix_id", id.to_le_bytes().to_vec(), 0);
        }
        if !under.is_empty() {
            z.push("children", vec![], under.len() as u32);
            under.into_iter().for_each(|c| bone(z, c));
        }
    }
    bone(&mut bones, 0);
    bones.root_value = 1;
    let mut mesh = Zed::default();
    let (data, start) = character::sample::mesh();
    let count = u32(&data, start).unwrap() & 0xFFFF;
    mesh.push("MESH_man", data, 3);
    mesh.push("MESH_man_START", (start as u32).to_le_bytes().to_vec(), 0);
    mesh.push("ref_count", count.to_le_bytes().to_vec(), 0);
    mesh.push("mtx_count", 2u32.to_le_bytes().to_vec(), 0);
    mesh.root_value = 1;
    let mut textures = Zed::parse(&textures()).unwrap();
    textures.push("renderphase", vec![1, 0, 0, 0], 0);
    textures.root_value += 1;
    let mut clips = Zed::default();
    clips.push("walk", motion::sample::clip().to_bytes(), 0);
    clips.root_value = 1;
    [
        ("CLIB_GEO.ZED", bones.to_bytes()),
        ("CLIB_MDL.ZED", mesh.to_bytes()),
        ("CLIB_PAL.ZED", palettes()),
        ("CLIB_TXR.ZED", textures.to_bytes()),
        ("CZANIM.ZAR", effects::sample::file()),
        ("MOTION_S.ZAR", clips.to_bytes()),
    ]
}

pub fn archive() -> Vec<u8> {
    let mut a = Archive::new_type2();
    for (name, data) in files() {
        a.add(&format!(r"RUN\MP\TST\{name}"), data);
    }
    a.to_bytes()
}

/// A folder of its own for one test, gone when it is dropped.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("map-editor-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// The map as TST.ZDB.
    pub fn zdb(&self) -> PathBuf {
        let path = self.0.join("TST.ZDB");
        std::fs::write(&path, archive()).unwrap();
        path
    }

    /// The map with a character in it, as TST.ZDB.
    pub fn people(&self) -> PathBuf {
        let mut a = Archive::parse(&archive()).unwrap();
        for (name, data) in people() {
            a.add(&format!(r"RUN\MP\TST\{name}"), data);
        }
        let path = self.0.join("TST.ZDB");
        std::fs::write(&path, a.to_bytes()).unwrap();
        path
    }

    /// The tables the maps share, beside the map: a guard who wears a tree and holds a crate, which fires.
    pub fn tables(&self) {
        use T::{F, L, S};
        let pair = |k, v| L(vec![S(k), L(v)]);
        let gear = |name, bone| {
            L(vec![
                pair("name", vec![S(name)]),
                pair("model", vec![S("tree.flt")]),
                pair(
                    "ofs",
                    vec![
                        S(bone),
                        L(vec![F(0.), F(1.), F(0.)]),
                        L(vec![F(0.), F(0.), F(0.)]),
                    ],
                ),
            ])
        };
        let characters = vec![
            pair("gear", vec![gear("hat", "head"), gear("cig", "larm")]),
            pair(
                "characters",
                vec![
                    S("guard"),
                    L(vec![
                        pair("model_name", vec![S("man.flt")]),
                        pair("anim_set", vec![S("Guards")]),
                        pair("default_gear", vec![S("hat"), S("cig")]),
                        pair(
                            "default_weapons",
                            vec![L(vec![pair("wep_name", vec![S("rifle")])])],
                        ),
                    ]),
                ],
            ),
        ];
        let sets = vec![L(vec![
            pair("anim_set_name", vec![S("Guards")]),
            pair(
                "anim_set_anims",
                vec![L(vec![
                    pair("type_name", vec![S("Stand")]),
                    pair("anim_name", vec![S("walk")]),
                ])],
            ),
        ])];
        let call = vec![
            pair("name", vec![S("show_cig")]),
            pair("time", vec![F(0.5)]),
        ];
        let walk = vec![
            S("anim_name"),
            L(vec![S("walk")]),
            S("NoFire"),
            L(vec![]),
            S("zanim_callback"),
            L(call),
        ];
        let motions = vec![pair("animations", vec![L(walk)])];
        let weapon = vec![L(vec![
            S("ZWEAPON"),
            L(vec![L(vec![
                S("InternalName"),
                L(vec![S("rifle")]),
                S("ModelName"),
                L(vec![S("crate")]),
                S("FireAnimName"),
                L(vec![S("show_cig")]),
                S("FireWait"),
                L(vec![F(0.1)]),
            ])]),
        ])];
        for (file, tables) in [
            (
                "READERC.ZAR",
                vec![
                    ("character.rdr", characters),
                    ("animset.rdr", sets),
                    ("motion.rdr", motions),
                ],
            ),
            ("ZWEAPON.ZAR", vec![("zweapon.rdr", weapon)]),
        ] {
            let mut z = Zed::default();
            for (name, table) in tables {
                z.push(name, build(table).to_bytes(), 0);
                z.root_value += 1;
            }
            std::fs::write(self.0.join(file), z.to_bytes()).unwrap();
        }
    }

    /// The map's files in a folder.
    pub fn loose(&self) -> PathBuf {
        let dir = self.0.join("TST");
        write_files(&dir);
        dir
    }
}

fn write_files(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for (name, data) in files() {
        std::fs::write(dir.join(name), data).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
