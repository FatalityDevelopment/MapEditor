//! Models of one game for another.

pub mod socom2;
pub mod to_ca;
pub mod to_socom2;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{
    Res, ca, safe_file,
    zipper::{
        character,
        package::{Model, Package},
    },
};
use socom2::Options;

/// What a conversion made.
pub struct Made {
    /// The package's name and its bytes.
    pub file: String,
    pub data: Vec<u8>,
    /// What the model is: a character, a weapon, a vehicle or a prop.
    pub kind: &'static str,
    /// The library it is in.
    pub library: String,
    pub triangles: usize,
    pub textures: usize,
    pub palettes: usize,
    pub clips: Vec<String>,
    /// What could not be kept.
    pub warnings: Vec<String>,
    /// The files of the package by themselves, for a folder.
    pub files: Vec<(String, Vec<u8>)>,
}

/// What a model of `p` is made for: SOCOM II's become Combined Assault's, others SOCOM II's.
pub fn is_for_socom2(p: &Package) -> bool {
    p.guest.is_some()
}

/// The start of a name in the game from a model's own, without what the packages put round it.
fn plain(name: &str) -> String {
    let name = character::skeleton_name(name).to_lowercase();
    let start = ["clib_", "island_", "n_"]
        .iter()
        .find_map(|s| name.strip_prefix(s));
    let kept = start.unwrap_or(&name).chars();
    let kept = kept.map(|c| if c.is_ascii_alphanumeric() { c } else { '_' });
    kept.collect::<String>().trim_matches('_').to_owned()
}

/// How a model is exported when nothing is said: `pack`, `name`, `clips` and `maxTextureSize` of `args` say otherwise.
pub fn options(p: &Package, m: &Model, args: &Value) -> Options {
    let text = |key: &str| args[key].as_str().map(str::trim).filter(|t| !t.is_empty());
    let id = ca::names::hash(&format!("{}/{}", m.archive, m.name)) & 0xF_FFFF;
    let start = p.guest.as_ref().map_or("s2", |g| g.short());
    let name = text("name").map_or_else(
        || {
            format!("{start}_{}", plain(&m.name))
                .chars()
                .take(31)
                .collect()
        },
        str::to_owned,
    );
    let clips = args["clips"].as_array().into_iter().flatten();
    Options {
        pack: text("pack").map_or_else(|| format!("mc{id:05x}"), str::to_owned),
        name,
        clips: clips.filter_map(|c| Some(c.as_str()?.to_owned())).collect(),
        most: match args["maxTextureSize"].as_u64() {
            Some(n) => (n as usize).clamp(8, 512),
            None => 64,
        },
    }
}

/// A model for the other game. `disc` is where SOCOM II is, which its packs are built on pieces of.
pub fn export(p: &Package, m: &Model, o: &Options, disc: Option<&Path>) -> Res<Made> {
    match &p.guest {
        None => to_ca::export(p, m, &o.name, &o.clips),
        Some(g) => {
            let disc = disc.ok_or(
                "SOCOM II is needed to build on: set mapEditor.socom2 to its disc image or RUN folder.",
            )?;
            g.to_socom2(m, &socom2::Templates::open(disc)?, o)
        }
    }
}

impl Made {
    /// Writes the package into `dir`, and its files into a folder beside it when it has some. The package's path.
    pub fn write(&self, dir: &Path) -> Res<PathBuf> {
        let path = dir.join(&self.file);
        safe_file::write(&path, &self.data, false)?;
        if !self.files.is_empty() {
            let own = path.with_extension("");
            std::fs::create_dir_all(&own).map_err(|e| format!("{}: {e}", own.display()))?;
            for (name, d) in &self.files {
                safe_file::write(&own.join(name), d, false)?;
            }
        }
        Ok(path)
    }

    pub fn json(&self) -> Value {
        json!({
            "file": self.file, "kind": self.kind, "library": self.library, "triangles": self.triangles,
            "textures": self.textures, "palettes": self.palettes, "clips": self.clips, "warnings": self.warnings,
        })
    }
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    //! A made-up `RUN` folder of SOCOM II with the pieces packs are built on.

    use std::path::PathBuf;

    use super::socom2::{Object, SOLDIER, Section, Visual, name_field, object, vertex};
    use crate::{
        fixture::{self, Folder},
        zipper::{
            layout::Geometry,
            pack::{Library, group, leaf},
            zdb::Archive,
            zed::Zed,
        },
    };

    pub fn run(dir: &Folder) -> PathBuf {
        let run = dir.0.join("socom2").join("RUN");
        std::fs::create_dir_all(&run).unwrap();
        let wood = Zed::parse(&fixture::textures()).unwrap().copy(0);
        let textures = |name: &str| {
            let mut z = Zed::default();
            z.add(&leaf("renderphase", vec![1, 0, 0, 0]));
            let mut own = wood.clone();
            name.clone_into(&mut own.name);
            z.add(&group("textures", vec![own]));
            z.to_bytes()
        };
        let save = |map: &str, files: Vec<(String, Vec<u8>)>| {
            let mut a = Archive::new_type2();
            for (name, d) in files {
                a.add(&format!(r"RUN\MP\{map}\{name}"), d);
            }
            std::fs::write(run.join(format!("{map}.ZDB")), a.to_bytes()).unwrap();
        };
        let people = |texture: &str| {
            let mut files = Vec::new();
            for (name, d) in fixture::people() {
                if !name.starts_with("CLIB_") {
                    continue;
                }
                let d = match name {
                    "CLIB_TXR.ZED" => textures(texture),
                    "CLIB_GEO.ZED" => {
                        let mut z = Zed::parse(&d).unwrap();
                        z.rename(z.find("man").unwrap(), SOLDIER);
                        z.to_bytes()
                    }
                    _ => d,
                };
                files.push((name.to_owned(), d));
            }
            files
        };
        let things = |library: &str, model: &str| {
            let mut g = Geometry::new(1.);
            for p in [[0.; 3], [16., 0., 0.], [0., 16., 0.]] {
                g.vertices.push(vertex(p, [0., 0., 1.], [0.; 2]));
            }
            g.triangle([0, 1, 2]);
            let visual = Visual {
                key: "N000_000".into(),
                sections: vec![Section {
                    texture: "wood.tif".into(),
                    batches: vec![(vec![[0x80; 4]; 3], g)],
                }],
                middle: [0.; 3],
            };
            // Made from a library of the same map, which is only asked for its headers.
            let like = crate::zipper::package::Package::open(&run.join("MP52.ZDB")).unwrap();
            let on = Object {
                library: Library::of(&like, "clib").unwrap(),
                name: "PROP",
                material: name_field("how it is drawn"),
                sent: [0x0100_0101, 0x6C01_8000],
            };
            let mut z = Zed::default();
            z.add(&object(model, &[visual], &on).unwrap());
            let mut scene = Zed::default();
            scene.add(&group("models", vec![]));
            [
                ("TXR", textures("wood.tif")),
                ("PAL", fixture::palettes()),
                ("GEO", scene.to_bytes()),
                ("MDL", z.to_bytes()),
            ]
            .map(|(end, d)| (format!("{library}_{end}.ZED"), d))
        };
        save("MP52", people("wood.tif"));
        save("M53", people("alban_ter03_sleave.tif"));
        save("M51", things("WEAP", "m4Acarbine_203").into());
        let all = [things("BCAR", "humvee"), things("MP61", "sandbags")];
        save("MP61", all.into_iter().flatten().collect());
        let mut clips = Zed::parse(&fixture::people()[5].1).unwrap();
        clips.rename(0, "seal_stand");
        std::fs::write(run.join("MOTION_P.ZAR"), clips.to_bytes()).unwrap();
        run
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, path::Path};

    use super::{
        socom2::{Options, Templates},
        to_socom2::{self, Source},
        *,
    };
    use crate::{
        ca,
        fixture::Folder,
        zipper::{
            model::Chunk,
            motion::{self, Library},
            package::{ModelKind, Package},
        },
    };

    fn options(name: &str) -> Options {
        Options {
            pack: "mtest".into(),
            name: name.into(),
            clips: Vec::new(),
            most: 64,
        }
    }

    fn open(dir: &Path, made: &Made) -> Package {
        let path = dir.join(&made.file);
        std::fs::write(&path, &made.data).unwrap();
        Package::open(&path).unwrap()
    }

    /// The corners of all triangles, in an order of their own, with their texture places.
    fn corners(all: &[Chunk]) -> Vec<[i32; 5]> {
        let of = |c: &Chunk| {
            let one = |v: &u16| {
                let (p, uv) = (c.positions[*v as usize], c.uvs[*v as usize]);
                let whole = |v: f32| (v * 50.).round() as i32;
                [
                    whole(p[0]),
                    whole(p[1]),
                    whole(p[2]),
                    whole(uv[0].rem_euclid(1.)) % 50,
                    whole(uv[1].rem_euclid(1.)) % 50,
                ]
            };
            c.triangles.iter().flatten().map(one).collect::<Vec<_>>()
        };
        let mut out: Vec<_> = all.iter().flat_map(of).collect();
        out.sort_unstable();
        out
    }

    fn near(a: &[[i32; 5]], b: &[[i32; 5]]) -> bool {
        a.len() == b.len()
            && a.iter().all(|a| {
                b.iter()
                    .any(|b| (0..3).all(|k| a[k].abs_diff(b[k]) <= 1) && a[3] == b[3])
            })
    }

    #[test]
    fn a_soldier_of_combined_assault_becomes_one_of_socom_2() {
        let dir = Folder::new("convert-ca");
        let t = Templates::open(&sample::run(&dir)).unwrap();
        let old = Package::open(&dir.people()).unwrap();
        let man = old.models().iter().find(|m| m.name == "MESH_man").unwrap();
        let before = corners(&old.mesh(man).unwrap());
        let p = Package::open(&ca::sample::write(&dir)).unwrap();
        let of = |k| p.models().iter().find(|m| m.kind == k).unwrap();
        let mut o = options("ca_guard");
        o.clips = vec![motion::names(&p, &Library::of(&p))[0].name.clone()];
        let guest = p.guest.as_ref().unwrap();
        let made = guest.to_socom2(of(ModelKind::Character), &t, &o).unwrap();
        assert_eq!(
            (made.library.as_str(), made.textures, made.palettes),
            ("CLIB", 1, 1)
        );
        assert_eq!(made.warnings, Vec::<String>::new());
        let q = open(&dir.0, &made);
        let m = q
            .models()
            .iter()
            .find(|m| m.name == "MESH_ca_guard")
            .unwrap();
        let mesh = q.mesh(m).unwrap();
        assert!(near(&before, &corners(&mesh)));
        let picture = |p: &Package, c: &Chunk| {
            let mut t = p.texture(c.texture.as_deref().unwrap(), None).unwrap().0;
            t.rgba.truncate(16);
            t.rgba
        };
        assert_eq!(picture(&q, &mesh[0]).len(), 16);
        let (clip, own) = motion::find(&q, &Library::of(&q), &o.clips[0], None).unwrap();
        assert!(own && clip.track("hips").is_some());

        let made = guest
            .to_socom2(of(ModelKind::Weapon), &t, &options("ak47"))
            .unwrap();
        assert_eq!((made.kind, made.library.as_str()), ("weapon", "WEAP"));
        let q = open(&dir.0, &made);
        let m = q.models().iter().find(|m| m.name == "ak47").unwrap();
        // A held weapon has the same again to be seen from afar.
        let one = |v: &str, all: Vec<Chunk>| {
            let own = all.into_iter().filter(|c| c.visual.starts_with(v));
            own.collect::<Vec<_>>()
        };
        for v in ["N000", "N001"] {
            assert!(near(
                &corners(&p.mesh(of(ModelKind::Weapon)).unwrap()),
                &corners(&one(v, q.mesh(m).unwrap()))
            ));
        }
        let texture = q.mesh(m).unwrap()[0].texture.clone().unwrap();
        assert!(q.texture(&texture, None).is_ok());
        assert!(guest.to_socom2(of(ModelKind::World), &t, &o).is_err());

        // As it is asked for from outside.
        let m = of(ModelKind::Weapon);
        let o = super::options(&p, m, &json!({ "maxTextureSize": 32 }));
        assert_eq!((o.name.as_str(), o.most, o.pack.len()), ("ca_ak47", 32, 7));
        assert!(export(&p, m, &o, None).is_err());
        let made = export(&p, m, &o, Some(&dir.0.join("socom2"))).unwrap();
        let path = made.write(&dir.0).unwrap();
        assert!(path.with_extension("").join("WEAP_MDL.ZED").is_file());
        let o = super::options(&old, man, &json!({ "clips": ["walk"] }));
        let made = export(&old, man, &o, None).unwrap();
        assert_eq!((made.file.as_str(), made.clips.len()), ("S2_MAN.ZDB", 1));
    }

    #[test]
    fn any_model_is_fitted_to_the_soldier() {
        let dir = Folder::new("convert-any");
        let t = Templates::open(&sample::run(&dir)).unwrap();
        let p = Package::open(&dir.people()).unwrap();
        let man = p.models().iter().find(|m| m.name == "MESH_man").unwrap();
        let mut mesh = p.mesh(man).unwrap();
        let before = corners(&mesh);
        // Twice as large, which the scale takes back.
        for c in &mut mesh {
            c.positions.iter_mut().flatten().for_each(|v| *v *= 2.);
            let skin = std::sync::Arc::make_mut(c.skin.as_mut().unwrap());
            for b in &mut std::sync::Arc::make_mut(&mut skin.skeleton).bones {
                (12..15).for_each(|k| {
                    b.world[k] *= 2.;
                    b.local[k] *= 2.;
                });
            }
        }
        let names = ["hips", "head", "larm"];
        let clip = motion::find(&p, &Library::of(&p), "walk", None).unwrap().0;
        let mut src = Source {
            mesh,
            kind: "character",
            scale: 0.5,
            bones: HashMap::from(names.map(|n| (n.to_owned(), n.to_owned()))),
            anchors: ["hips", "head"]
                .map(|n| (n.to_owned(), format!("Bip {n}|{n}")))
                .into(),
            points: Vec::new(),
            clips: vec![("walk".into(), clip.clone())],
            texture: Box::new(|n| Ok(p.texture(n, None)?.0)),
            warnings: Vec::new(),
        };
        let made = to_socom2::export(&src, &t, &options("man2")).unwrap();
        let q = open(&dir.0, &made);
        let m = q.models().iter().find(|m| m.name == "MESH_man2").unwrap();
        assert!(near(&before, &corners(&q.mesh(m).unwrap())));
        let (new, _) = motion::find(&q, &Library::of(&q), "walk", None).unwrap();
        let bones = character_of(&q, m);
        let old_bones = character_of(&p, man);
        for time in [0., clip.seconds / 2.] {
            let a = motion::pose(&old_bones, Some(&clip), time);
            let b = motion::pose(&bones, Some(&new), time);
            let turn = |all: &[motion::Posed]| {
                let at = motion::bone_of(all, "hips").unwrap();
                motion::turn_of(&all[at].world)
            };
            let same: f32 = turn(&a).iter().zip(turn(&b)).map(|(a, b)| a * b).sum();
            assert!(same.abs() > 0.999, "{time}: {same}");
        }

        src.kind = "weapon";
        src.clips.clear();
        for c in &mut src.mesh {
            c.skin = None;
        }
        let made = to_socom2::export(&src, &t, &options("post")).unwrap();
        let q = open(&dir.0, &made);
        let m = q.models().iter().find(|m| m.name == "post").unwrap();
        let mut far = q.mesh(m).unwrap();
        far.retain(|c| c.visual.starts_with("N001"));
        assert!(near(&before, &corners(&far)));
        src.kind = "prop";
        let made = to_socom2::export(&src, &t, &options("post")).unwrap();
        assert_eq!(made.library, "PROP");
        let mut o = options("post");
        o.pack = "test".into();
        assert!(to_socom2::export(&src, &t, &o).is_err());
        assert!(Templates::open(&dir.0).is_err());
    }

    fn character_of(
        p: &Package,
        m: &crate::zipper::package::Model,
    ) -> crate::zipper::character::Skeleton {
        crate::zipper::character::skeleton(p, m).unwrap()
    }
}
