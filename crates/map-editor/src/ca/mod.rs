//! SOCOM 3 and Combined Assault, and Fireteam Bravo 1 and 2 on the PSP. Their files are the game's own objects as it
//! has them in memory, with offsets for pointers, and names are left out: only their CRC-32 is there.

mod clips;
mod edits;
pub(crate) mod ge;
mod library;
mod missions;
pub mod names;
mod package;
#[cfg(any(test, feature = "fixture"))]
pub mod sample;
mod tables;
mod to_socom2;
pub mod writer;

pub use library::texture_name;
pub use package::{Ca, archive_name, locations};

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{
        fixture::Folder,
        matrix::position_of,
        scene::{Layer, Scene},
        session::Session,
        zipper::{
            geo::{At, Kind},
            motion::{self, Library},
            package::{ModelKind, Package},
        },
    };

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 0.02)
    }

    #[test]
    fn a_location_has_its_island_people_and_missions() {
        let dir = Folder::new("ca");
        let path = sample::write(&dir);
        let run = path.parent().unwrap();
        let own = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(locations(run)[own], "WHARF");
        let s = Session::open(&run.join("WHARF").join("MP7DEM.ZDB")).unwrap();
        assert_eq!(s.status("x")["map"], "MP7DEM");
        let mut s = Session::open(&path).unwrap();
        let p = &s.package;
        assert_eq!(p.game(), "SOCOM 3 / Combined Assault");
        let status = s.status("x");
        assert_eq!(status["map"], "SP422");
        assert_eq!(status["maps"].as_array().unwrap().len(), 2);

        let kinds = |k: ModelKind| p.models().iter().filter(|m| m.kind == k).count();
        assert_eq!(
            [
                ModelKind::World,
                ModelKind::Character,
                ModelKind::Weapon,
                ModelKind::Prop
            ]
            .map(kinds),
            [1, 1, 1, 2]
        );
        let all = p.instances().unwrap();
        let names: Vec<_> = all
            .iter()
            .map(|i| (i.name.contains("/inst_"), i.fixed))
            .collect();
        // The ground, the crate and the fence, then a tree twice; the third is put away.
        assert_eq!(
            names,
            [
                (false, false),
                (false, false),
                (false, false),
                (true, true),
                (true, true)
            ]
        );
        assert!(
            near(position_of(&all[1].matrix), [100., 0., -10.]),
            "{:?}",
            all[1]
        );
        assert!(all.iter().all(|i| i.kind == Kind::Model && i.resolved));
        let scene = Scene::build(p, None).unwrap();
        let world = scene.items.iter().filter(|i| i.layer == Layer::World);
        assert!(
            world.clone().count() == 5
                && world
                    .flat_map(|i| &i.mesh.parts)
                    .all(|p| p.picture.is_some())
        );
        assert_eq!((scene.min[0], scene.max[0]), (-400., 400.));
        let points = p.points();
        assert_eq!(points[0].name, "s_Able1");
        assert!(near(
            [points[0].x, points[0].y.unwrap(), points[0].z],
            [-395., 12.5, -295.]
        ));
        assert_eq!(points[2].name, "car1");

        s.go("mp7dem").unwrap();
        assert_eq!(s.package.points().len(), 2);
        assert!(s.go("SP1").is_err());
    }

    #[test]
    fn a_character_stands_and_moves_as_in_socom_2() {
        let dir = Folder::new("ca-guard");
        let before = Package::open(&dir.people()).unwrap();
        let m = before
            .models()
            .iter()
            .find(|m| m.name == "MESH_man")
            .unwrap();
        let old = before.mesh(m).unwrap();
        let old_clip = motion::find(&before, &Library::of(&before), "walk", None)
            .unwrap()
            .0;
        let p = Package::open(&sample::write(&dir)).unwrap();
        let m = p
            .models()
            .iter()
            .find(|m| m.kind == ModelKind::Character)
            .unwrap();
        let new = p.mesh(m).unwrap();
        assert_eq!(old.len(), new.len());
        for (a, b) in old.iter().zip(&new) {
            assert_eq!(a.triangles, b.triangles);
            assert!(
                a.positions
                    .iter()
                    .zip(&b.positions)
                    .all(|(a, b)| near(*a, *b))
            );
            assert!(a.texture.is_none() || p.has_texture(b.texture.as_deref().unwrap()));
        }
        let (clip, _) = motion::find(&p, &Library::of(&p), "clip_walk", None)
            .or_else(|_| {
                let name = format!("clip_{:08x}", names::hash("walk"));
                motion::find(&p, &Library::of(&p), &name, None)
            })
            .unwrap();
        assert_eq!(clip.tracks.len(), old_clip.tracks.len());
        assert_eq!((clip.seconds, clip.intervals > 0), (old_clip.seconds, true));
    }

    #[test]
    fn tables_name_who_is_there_and_with_what() {
        let dir = Folder::new("ca-tables");
        let p = Package::open(&sample::write(&dir)).unwrap();
        let t = crate::zipper::mission::tables(&p).unwrap();
        let player = &t["actors"][0];
        assert_eq!(
            player["character"]["model"],
            "COMMON.ZDB|clib:clib_".to_owned() + &format!("{:08x}", names::hash("guard"))
        );
        assert_eq!(
            player["character"]["weapon"],
            "COMMON.ZDB|weap_ak47.rdr:ak47"
        );
        assert_eq!(
            player["character"]["weapons"][0]["name"],
            "ASSAULT RIFLE: AG-94"
        );
        assert_eq!(
            player["starts"][0],
            json!({ "point": "s_Able1", "value": 5 })
        );
        assert_eq!(t["texts"]["_15020_SPECTER_OCN_MSG"], "SPECTER");
        assert_eq!(t["actors"][1]["starts"][0]["point"], "car1");
        assert_eq!(t["mission"]["valves"][0]["name"], "CurrentMission");
        assert_eq!(t["valves"][0]["value"], 15);
        assert_eq!(t["objectives"][0]["location"], json!([-440., -380.]));
        assert_eq!(t["mission"]["weaponSlots"].as_array().unwrap().len(), 2);
        let scene = Scene::build(&p, None).unwrap();
        let crowd = crate::crowd::Crowd::of(&p, &t, &scene, None);
        assert_eq!(crowd.figures.len(), 2);
    }

    #[test]
    fn edits_are_undone_and_saved_in_place() {
        let dir = Folder::new("ca-edits");
        let path = sample::write(&dir);
        let before = std::fs::read(&path).unwrap();
        let mut s = Session::open(&path).unwrap();
        let mut m = s.package.instances().unwrap()[1].matrix;
        (m[12], m[14]) = (50., 60.);
        let ops = [
            json!({ "op": "moveInstance", "placedIndex": 1, "matrix": m }),
            json!({ "op": "movePoint", "name": "s_able1", "position": [-499., 14., -479.] }),
            json!({ "op": "setPoint", "name": "s_Able1", "newName": "s_new" }),
            json!({ "op": "mapTable", "table": "vehicles.rdr", "path": [0, "starts", 0], "values": ["guard1", 3] }),
            json!({ "op": "mapTable", "table": "mission.rdr", "path": ["Valves", 0, "VALUE"], "values": [9] }),
            json!({ "op": "mapTable", "table": "mission.rdr", "path": ["Weapons", 1], "values": [0x57D8_3981u32] }),
        ];
        for op in &ops {
            s.edit(op).unwrap_or_else(|e| panic!("{op}: {e}"));
        }
        for bad in [
            json!({ "op": "moveInstance", "placedIndex": 3, "position": [0, 0, 0] }),
            json!({ "op": "movePoint", "name": "s_new", "position": [9000, 0, 0] }),
            json!({ "op": "movePoint", "name": "car1", "position": [0, 0, 0] }),
            json!({ "op": "setPoint", "name": "s_new", "newName": "guard1" }),
            json!({ "op": "deleteInstance", "geoIndex": 0 }),
        ] {
            assert!(s.edit(&bad).is_err(), "{bad}");
        }
        assert_eq!(s.dirty().len(), 4);
        s.save(None).unwrap();
        assert!(s.dirty().is_empty());
        let t = Session::open(&path).unwrap();
        let all = t.package.instances().unwrap();
        assert!(near(position_of(&all[1].matrix), [50., 0., 60.]));
        assert_eq!(all[1].at, At::Placed(1));
        let p = &t.package.points()[0];
        assert_eq!((p.name.as_str(), p.cell, p.y), ("s_new", [0, 2], Some(14.)));
        let tables = crate::zipper::mission::tables(&t.package).unwrap();
        assert_eq!(
            tables["actors"][0]["starts"][0],
            json!({ "point": "guard1", "value": 3 })
        );
        assert_eq!(tables["valves"][0]["value"], 9);
        while s.undo().is_ok() {}
        assert!(!s.dirty().is_empty());
        s.save(None).unwrap();
        assert!(std::fs::read(&path).unwrap() == before);
    }

    #[test]
    fn a_psp_map_is_its_whole_folder() {
        let dir = Folder::new("ca-psp");
        let path = sample::write_psp(&dir);
        let mut s = Session::open(&path).unwrap();
        assert_eq!(s.package.game(), "SOCOM: Fireteam Bravo 2");
        assert_eq!(s.status("x")["maps"][0]["about"], "Campaign");
        let all = s.package.instances().unwrap();
        let fixed: Vec<_> = all.iter().map(|i| i.fixed).collect();
        assert_eq!(fixed, [false, false, true]);
        let scene = Scene::build(&s.package, None).unwrap();
        assert_eq!((scene.min[0], scene.max[0]), (-300., 300.));
        let t = s.package.texture("ca_".to_owned().as_str(), None);
        assert!(t.is_err());
        let list = s.package.texture_list();
        assert_eq!(list.len(), 2);
        let t = s.package.texture(&list[0].name, None).unwrap().0;
        assert_eq!((t.header.width, t.rgba[3]), (8, 255));
        s.edit(&json!({ "op": "moveInstance", "placedIndex": 0, "position": [5, 0, 5] }))
            .unwrap();
        let to = dir.0.join("out");
        std::fs::create_dir_all(&to).unwrap();
        let written = s.save(Some(&to)).unwrap();
        assert_eq!(written, [to.join("DESERT_SP1").join("M1.ZDB")]);
        let again = Session::open(&written[0])
            .unwrap()
            .package
            .instances()
            .unwrap();
        assert!(near(position_of(&again[0].matrix), [5., 0., 5.]));
    }
}
