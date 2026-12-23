//! Grand Theft Auto: San Andreas on the PS2: its disc, one of its archives, or one model. What the files hold is on the
//! shelf, which stays as it was read; edits keep the changed files beside it, whole, by their names in the archives.

mod clips;
mod clothes;
mod clump;
mod draw;
mod edits;
mod files;
mod map;
mod pictures;
mod placed;
#[cfg(any(test, feature = "fixture"))]
pub mod sample;
mod shelf;
mod to_socom2;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::{Value, json};

use crate::{
    Res,
    convert::{
        Made,
        socom2::{Options, Templates},
    },
    guest::{Guest, Listed, Place, Written, instance_of, is_rigid, unknown},
    matrix::{Matrix, Vec3},
    models::{changes, tint_of, transform, which},
    ops::{placement, position, text},
    store::Content,
    zipper::{
        character::Skeleton,
        edits::Changed,
        geo::Instance,
        model::Chunk,
        motion::Clip,
        package::{Model, ModelKind},
        points::Point,
        texture::Texture,
        vertices::{Changes, moved, tinted},
    },
};

use clothes::OUTFIT;
use clump::Clump;
use files::Img;
use map::{Area, Map, Spot, WATER};
use shelf::Shelf;
use shelf::within;

const GAME: &str = "Grand Theft Auto: San Andreas";
const NOON: u32 = 12;

#[derive(Clone)]
pub struct Gta {
    source: PathBuf,
    shelf: Arc<Shelf>,
    map: Map,
    /// The part of the map that is looked at; none when there is no map.
    place: Option<String>,
    hour: u32,
    water: Option<Arc<(Model, Vec<Chunk>)>>,
    /// The files that are changed, by the names edits have for them.
    edited: BTreeMap<String, Arc<[u8]>>,
}

impl Gta {
    /// The game at a path; none when it is not this one's.
    pub fn open(path: &Path) -> Res<Option<Self>> {
        let Some(shelf) = Shelf::open(path)? else {
            return Ok(None);
        };
        let map = Map::read(&shelf);
        let _ = shelf.near.set(map.near());
        let source = match path.parent() {
            Some(root) if shelf.is_disc && path.ends_with("MODELS") => root.to_owned(),
            _ => path.to_owned(),
        };
        let mut out = Self {
            source,
            shelf: Arc::new(shelf),
            map,
            place: None,
            hour: NOON,
            water: None,
            edited: BTreeMap::new(),
        };
        if !out.map.is_empty()
            && let Some(home) = out.map.home()
        {
            out = out.at(&home)?;
        }
        Ok(Some(out))
    }

    fn at(&self, id: &str) -> Res<Self> {
        let areas = self.map.areas();
        let i = areas.iter().position(|a| a.id.eq_ignore_ascii_case(id));
        let i = i.ok_or_else(|| format!("The map has no part {id}."))?;
        let water = map::water(&self.shelf, &areas[i], self.shelf.models.len() + i);
        Ok(Self {
            place: Some(areas[i].id.clone()),
            water: water.map(Arc::new),
            ..self.clone()
        })
    }

    fn area(&self) -> Res<&Area> {
        let none =
            "There is no map here. The game's disc image, or a folder with all of it, has one.";
        let own = self.place.as_ref().and_then(|p| self.map.area(p));
        own.ok_or_else(|| none.into())
    }

    fn spots(&self) -> Res<Vec<Spot>> {
        Ok(self.map.spots(&self.shelf, self.area()?, self.hour))
    }

    /// The thing an edit is about, and where it is.
    fn spot(&self, op: &Value) -> Res<(Instance, Spot)> {
        let all = self.instances()?;
        let (i, thing) = instance_of(&all, op)?;
        let spot = self.spots()?.get(i).copied().filter(|_| !thing.fixed);
        let spot = spot.ok_or_else(|| {
            format!("{} is seen from another part of the map, or is water. Things are changed in their own part.", thing.name)
        })?;
        Ok((thing.clone(), spot))
    }

    /// What edits call a model's file.
    fn key(&self, m: &Model) -> String {
        format!("{}/{}.dff", m.archive, m.name)
    }

    fn data(&self, m: &Model) -> Res<Arc<[u8]>> {
        match self.edited.get(&self.key(m)) {
            Some(d) => Ok(d.clone()),
            None => Ok(self.shelf.read(m.index)?.into()),
        }
    }

    /// The model of a file.
    fn model_at(&self, name: &str) -> Option<&Model> {
        let (archive, file) = name.rsplit_once('/')?;
        let own = file.strip_suffix(".dff")?;
        let m = &self.shelf.models[self.shelf.find(&format!("{archive}:{own}"))?];
        self.shelf.places[m.index].is_some().then_some(m)
    }

    fn model_of(&self, op: &Value) -> Res<&Model> {
        let name = text(op, "model")?;
        let full = match op["archive"].as_str() {
            Some(a) => format!("{a}:{name}"),
            None => name.to_owned(),
        };
        let found = self.shelf.find(&full).map(|i| &self.shelf.models[i]);
        found.ok_or_else(|| format!("The package has no model {name}."))
    }

    /// The files the player is dressed from.
    fn dressed(&self, m: &Model) -> Res<Vec<Arc<[u8]>>> {
        let one = |(name, _): &(&str, &[&str])| {
            let i = self.shelf.find(&format!("{}:{name}", m.archive));
            let i = i.ok_or_else(|| format!("{} has no {name}.", m.archive))?;
            self.data(&self.shelf.models[i])
        };
        OUTFIT.iter().map(one).collect()
    }

    fn draw(&self, m: &Model) -> Res<Vec<Chunk>> {
        if self.shelf.places[m.index].is_none() {
            return draw::player(&self.shelf, m, &self.dressed(m)?);
        }
        draw::chunks(&self.shelf, m, &self.data(m)?)
    }

    fn placed(&self, m: &Matrix) -> Res<()> {
        if is_rigid(m) && m.iter().all(|v| v.is_finite()) {
            return Ok(());
        }
        Err(format!(
            "The things of {GAME} have no scale: move or turn them."
        ))
    }

    fn edit_map(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let none = || json!({});
        match text(op, "op")? {
            "moveInstance" => {
                let (thing, spot) = self.spot(op)?;
                let to = placement(op, &thing.matrix, false)?;
                self.placed(&to)?;
                let follow = op["followLod"] != false;
                let (changed, warnings) = self.map.move_to(&spot, &to, follow)?;
                let label = format!("Move {}", thing.model);
                Ok((label, changed, json!({ "warnings": warnings })))
            }
            "deleteInstance" => {
                let (thing, spot) = self.spot(op)?;
                Ok((
                    format!("Delete {}", thing.model),
                    self.map.delete(&spot)?,
                    none(),
                ))
            }
            "duplicateInstance" => {
                let (thing, spot) = self.spot(op)?;
                let to = placement(op, &thing.matrix, false)?;
                self.placed(&to)?;
                let (changed, name) = self.map.copy(&self.shelf, &spot, &to)?;
                let label = format!("Copy {}", thing.model);
                Ok((label, changed, json!({ "newInstance": name })))
            }
            _ => {
                if op["matrix"].is_null() {
                    position(op)?;
                }
                let m = self.model_of(op)?;
                let to = placement(op, &crate::matrix::IDENTITY, false)?;
                self.placed(&to)?;
                let made = self.map.place(&self.shelf, self.area()?, m.index, &to)?;
                Ok((
                    format!("Add {}", m.name),
                    made.0,
                    json!({ "newInstance": made.1 }),
                ))
            }
        }
    }

    fn edit_model(&self, op: &Value) -> Res<(String, Changed, Value)> {
        let m = self.model_of(op)?;
        let d = self.data(m)?;
        let made = |label: String, d: Vec<u8>| Ok((label, vec![(self.key(m), d)], json!({})));
        let whole = |key: &str| {
            let v = op[key].as_u64().map(|v| v as usize);
            v.ok_or_else(|| {
                format!("This edit needs \"{key}\", a number of describe_model's parts.")
            })
        };
        let vertices = |label: String, mesh: &[Chunk], changes: &Changes| {
            made(label, edits::set_vertices(&d, mesh, changes)?)
        };
        match text(op, "op")? {
            "moveFrame" => {
                let d = edits::move_frame(&d, whole("frame")?, position(op)?)?;
                made(format!("Move a frame of {}", m.name), d)
            }
            "setMaterial" => {
                let color = match &op["color"] {
                    Value::Null => None,
                    v => {
                        let list = v.as_array().into_iter().flatten();
                        let all: Vec<u8> = list
                            .filter_map(|c| u8::try_from(c.as_u64()?).ok())
                            .collect();
                        let four = all
                            .try_into()
                            .map_err(|_| "\"color\" is [r, g, b, a], each to 255.")?;
                        Some(four)
                    }
                };
                let texture = op["texture"].as_str();
                if color.is_none() && texture.is_none() {
                    return Err("This edit needs \"color\" or \"texture\".".into());
                }
                if let Some(t) = texture
                    && self.shelf.texture(t, Some(&m.namespace)).is_err()
                {
                    return Err(format!(
                        "The dictionaries of {} have no texture {t}.",
                        m.name
                    ));
                }
                let (g, i) = (whole("geometry")?, whole("material")?);
                let d = edits::set_material(&d, g, i, color, texture)?;
                made(format!("Change a material of {}", m.name), d)
            }
            "retexture" => {
                let (from, to) = (text(op, "from")?, text(op, "to")?);
                if self.shelf.texture(to, Some(&m.namespace)).is_err() {
                    return Err(format!(
                        "The dictionaries of {} have no texture {to}.",
                        m.name
                    ));
                }
                let mut now = d.to_vec();
                let c = Clump::parse(&d)?;
                let mut any = false;
                for (g, own) in c.geometries.iter().enumerate() {
                    for (i, material) in own.materials.iter().enumerate() {
                        let shown = self.shelf.texture_of(m, own, i);
                        let is = |t: &Option<String>| {
                            t.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(from))
                        };
                        if is(&material.texture) || is(&shown) {
                            now = edits::set_material(&now, g, i, None, Some(to))?;
                            any = true;
                        }
                    }
                }
                if !any {
                    return Err(format!("{} has nothing drawn with {from}.", m.name));
                }
                made(format!("Draw {} with {to}", m.name), now)
            }
            "setVertices" => {
                let changes = changes(op)?;
                let count: usize = changes.values().map(Vec::len).sum();
                let label = format!("Change {count} vertices of {}", m.name);
                vertices(label, &self.draw(m)?, &changes)
            }
            "transformVertices" => {
                let (mesh, which) = (self.draw(m)?, which(op)?);
                let by = transform(op, || which.middle(&mesh))?;
                let (changes, mirrored) = moved(&mesh, &by, &which)?;
                if mirrored {
                    return Err(format!("The models of {GAME} cannot be mirrored."));
                }
                vertices(format!("Move parts of {}", m.name), &mesh, &changes)
            }
            _ => {
                let mesh = self.draw(m)?;
                let changes = tinted(&mesh, &tint_of(op)?)?;
                vertices(format!("Tint {}", m.name), &mesh, &changes)
            }
        }
    }
}

impl Guest for Gta {
    fn game(&self) -> &'static str {
        GAME
    }

    fn short(&self) -> &'static str {
        "gta"
    }

    fn source(&self) -> Option<&Path> {
        Some(&self.source)
    }

    fn models(&self) -> &[Model] {
        &self.shelf.models
    }

    fn resolve(&self, name: &str) -> Option<&Model> {
        if name == WATER {
            return self.water.as_ref().map(|w| &w.0);
        }
        self.shelf.find(name).map(|i| &self.shelf.models[i])
    }

    fn mesh(&self, m: &Model) -> Res<Vec<Chunk>> {
        if m.index < self.shelf.models.len() {
            return self.draw(m);
        }
        let water = self.water.as_ref().filter(|w| w.0.index == m.index);
        let water = water.ok_or("That is the water of another part of the map.")?;
        Ok(water.1.clone())
    }

    fn skeleton(&self, m: &Model) -> Option<Skeleton> {
        if m.kind != ModelKind::Character || m.index >= self.shelf.models.len() {
            return None;
        }
        let d = match self.shelf.places[m.index] {
            Some(_) => self.data(m).ok()?,
            None => self.dressed(m).ok()?.into_iter().next()?,
        };
        let c = Clump::parse(&d).ok().filter(draw::is_worn)?;
        Some(draw::skeleton(&self.shelf, &c))
    }

    fn parts(&self, m: &Model) -> Option<Value> {
        self.shelf.places.get(m.index)?.as_ref()?;
        let mut out = edits::parts(&self.data(m).ok()?).ok()?;
        let all = self.shelf.choices(m).into_iter();
        let named = all.map(|t| json!({ "name": t.name, "dictionary": t.archive }));
        out["textures"] = named.collect();
        Some(out)
    }

    fn stamp(&self, (_, index): (&str, usize)) -> usize {
        let Some(m) = self.shelf.models.get(index) else {
            return 0;
        };
        let of = |key: &str| self.edited.get(key).map_or(0, |d| d.as_ptr() as usize);
        if self.shelf.places[index].is_some() {
            return of(&self.key(m));
        }
        let parts = OUTFIT
            .iter()
            .map(|o| of(&format!("{}/{}.dff", m.archive, o.0)));
        parts.fold(0, |all, p| all.rotate_left(7) ^ p)
    }

    fn by_namespace(&self) -> bool {
        true
    }

    fn textures(&self) -> Vec<Listed> {
        self.shelf.listed().to_vec()
    }

    fn textures_of(&self, m: Option<&Model>) -> Option<Vec<Listed>> {
        Some(m.map_or(Vec::new(), |m| self.shelf.choices(m)))
    }

    fn texture(&self, name: &str, prefer: Option<&str>) -> Res<Texture> {
        self.shelf.texture(name, prefer)
    }

    fn has_texture(&self, name: &str) -> bool {
        self.shelf.texture(name, None).is_ok()
    }

    fn instances(&self) -> Res<Vec<Instance>> {
        let spots = self.spots()?;
        let all = spots.iter().enumerate();
        let mut out: Vec<Instance> = all
            .map(|(i, s)| self.map.instance(&self.shelf, i, s))
            .collect();
        if self.water.is_some() {
            out.push(map::water_instance(out.len()));
        }
        Ok(out)
    }

    fn points(&self) -> Vec<Point> {
        Vec::new()
    }

    fn room(&self) -> Option<(Vec3, Vec3)> {
        let a = self.area().ok()?;
        Some((a.low, a.high))
    }

    fn clips(&self) -> Arc<Vec<(String, Clip)>> {
        self.shelf.clips()
    }

    fn weapons(&self) -> Vec<(String, String)> {
        let all = self
            .shelf
            .models
            .iter()
            .filter(|m| m.kind == ModelKind::Weapon);
        all.map(|m| (m.name.clone(), m.name.clone())).collect()
    }

    fn held(&self) -> Option<Matrix> {
        Some(placed::DOWN)
    }

    fn hour(&self) -> Option<u32> {
        self.place.as_ref().map(|_| self.hour)
    }

    fn at_hour(&self, hour: u32) -> Res<Arc<dyn Guest>> {
        self.area()?;
        Ok(Arc::new(Self {
            hour,
            ..self.clone()
        }))
    }

    fn places(&self) -> Vec<Place> {
        if self.map.is_empty() {
            return Vec::new();
        }
        let of = |a: &Area| Place {
            id: a.id.clone(),
            about: a.about.clone(),
        };
        self.map.areas().iter().map(of).collect()
    }

    fn place(&self) -> Option<&str> {
        self.place.as_deref()
    }

    fn go(&self, id: &str) -> Res<Arc<dyn Guest>> {
        Ok(Arc::new(self.at(id)?))
    }

    fn count(&self) -> usize {
        let models = self.shelf.places.iter().flatten().count();
        models + self.map.count()
    }

    fn file(&self, name: &str) -> Option<Arc<[u8]>> {
        if let Some(d) = self.edited.get(name) {
            return Some(d.clone());
        }
        if let Some(i) = self.map.sheet(name) {
            return Some(self.map.data(i));
        }
        Some(self.shelf.read(self.model_at(name)?.index).ok()?.into())
    }

    fn with(&self, name: &str, data: Arc<[u8]>) -> Res<Arc<dyn Guest>> {
        let mut out = self.clone();
        if let Some(i) = self.map.sheet(name) {
            out.map = self.map.with(&self.shelf, i, data.clone())?;
        } else {
            let known = self.model_at(name);
            known.ok_or_else(|| format!("The package has no {name}."))?;
            Clump::parse(&data)?;
        }
        out.edited.insert(name.to_owned(), data);
        Ok(Arc::new(out))
    }

    fn edit(&self, op: &Value) -> Res<(String, Changed, Value)> {
        match text(op, "op")? {
            "moveInstance" | "deleteInstance" | "duplicateInstance" | "placeInstance" => {
                self.edit_map(op)
            }
            "moveFrame" | "setMaterial" | "setVertices" | "transformVertices"
            | "tintVertexColors" | "retexture" => self.edit_model(op),
            _ => Err(unknown(
                GAME,
                op,
                "moveInstance, deleteInstance, duplicateInstance, placeInstance, setVertices, transformVertices, \
                 tintVertexColors, retexture, moveFrame and setMaterial",
            )),
        }
    }

    fn to_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        self.make_socom2(m, t, o)
    }

    fn save(&self, names: &[String]) -> Res<Vec<Written>> {
        let mut out = Vec::new();
        let mut archives: BTreeMap<usize, Vec<(&str, &[u8])>> = BTreeMap::new();
        for name in names {
            let gone = || format!("{name} is not changed.");
            let d = self.edited.get(name).ok_or_else(gone)?;
            let (dir, file) = name.rsplit_once('/').ok_or_else(gone)?;
            if let Some(i) = self.shelf.archives.iter().position(|a| a.name == dir) {
                archives.entry(i).or_default().push((file, d));
                continue;
            }
            // A file of its own: a list of the map by its path, or a model.
            let source = match self.shelf.files.get(name) {
                Some(path) => path.clone(),
                None => {
                    let i = self.model_at(name).ok_or_else(gone)?.index;
                    self.shelf.places[i].clone().ok_or_else(gone)?.path
                }
            };
            out.push(Written {
                place: self.place_of(&source),
                source,
                data: Content::Whole(d.clone()),
            });
        }
        for (i, all) in archives {
            // From the archive as it is now, so that what is not edited stays as it is.
            let old = &self.shelf.archives[i];
            let now = Img::open(&old.path)?;
            let (len, parts) = now.parts(&all)?;
            // The disc has the first archive twice, and the game reads from either.
            let place = self.place_of(&old.path);
            let twin = format!("{}_1.IMG", place.strip_suffix(".IMG").unwrap_or(&place));
            let twin = self.shelf.files.get(&twin).filter(|_| self.shelf.is_disc);
            let twin = twin.filter(|t| Img::open(t).is_ok_and(|t| t.is_like(&now)));
            for path in [Some(&old.path), twin].into_iter().flatten() {
                out.push(Written {
                    source: path.clone(),
                    place: self.place_of(path),
                    data: Content::Patched {
                        from: path.clone(),
                        len,
                        parts: parts.clone(),
                    },
                });
            }
        }
        Ok(out)
    }
}

impl Gta {
    /// Where a file is on the disc.
    fn place_of(&self, path: &Path) -> String {
        let found = self.shelf.files.iter().find(|f| f.1 == path);
        found.map_or_else(
            || {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_uppercase()
            },
            |f| f.0.clone(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        convert, disc,
        fixture::Folder,
        matrix::position_of,
        scene::{Layer, Scene},
        session::Session,
        zipper::{
            motion::{self, Library},
            package::Package,
        },
    };

    fn near(a: [f32; 3], b: [f32; 3]) {
        assert!(
            (0..3).all(|k| (a[k] - b[k]).abs() < 2e-3),
            "{a:?} is not {b:?}"
        );
    }

    fn model<'a>(p: &'a Package, name: &str) -> &'a Model {
        p.resolve(name).unwrap_or_else(|| panic!("no {name}"))
    }

    #[test]
    fn a_disc_has_its_models() {
        let dir = Folder::new("gta");
        let p = Package::open(&sample::write(&dir)).unwrap();
        assert_eq!((p.game(), p.is_zdb), (GAME, false));
        let kinds = |k: ModelKind| p.models().iter().filter(|m| m.kind == k).count();
        // The player, their five clothes and a person.
        assert_eq!(
            [ModelKind::Character, ModelKind::Weapon, ModelKind::Prop].map(kinds),
            [7, 1, 5]
        );
        let c = &p.mesh(model(&p, "box")).unwrap()[0];
        assert_eq!(c.triangles, [[0, 1, 2], [2, 1, 3]]);
        near(c.positions[3], [1., 2., 0.]);
        assert_eq!((c.uvs[0], c.uvs[3]), ([0., 0.], [1., 1.]));
        assert_eq!(c.colors.as_ref().unwrap()[0], [128, 64, 0, 128]);
        let space = p.texture_namespace(&model(&p, "box").namespace);
        let t = p.texture("wall", space).unwrap().0;
        assert_eq!((t.rgba[0], t.rgba[(3 * 16 + 5) * 4 + 1]), (50, 53));
        assert_eq!((t.rgba[3], t.header.blend), (255, false));

        // Paint, the wheel on each axle, and nothing that is broken.
        let car = p.mesh(model(&p, "landstal")).unwrap();
        let what: Vec<&str> = car.iter().map(|c| c.visual.as_str()).collect();
        let axles = [
            "wheel_rf_dummy",
            "wheel_lf_dummy",
            "wheel_rb_dummy",
            "wheel_lb_dummy",
        ];
        assert_eq!(what, [&["chassis"][..], &axles].concat());
        assert_eq!(car[0].colors.as_ref().unwrap()[0], [5, 5, 0, 128]);
        near(car[1].positions[3], [1.5, 1., -2.]);
        near(car[4].positions[3], [-1.75, 1.5, 2.]);
        let offsets: std::collections::HashSet<usize> = car.iter().map(|c| c.offset).collect();
        assert_eq!(offsets.len(), 5);
        let t = p.texture("tyre", Some(&model(&p, "landstal").namespace));
        assert_eq!(t.unwrap().0.rgba[0], 6);
        assert_eq!(
            p.texture_list().iter().filter(|t| t.name == "wall").count(),
            1
        );
    }

    #[test]
    fn people_stand_and_move() {
        let dir = Folder::new("gta-people");
        let p = Package::open(&sample::write(&dir)).unwrap();
        let mesh = p.mesh(model(&p, "male01")).unwrap();
        near(mesh[0].positions[0], [1., 0., 0.]);
        near(mesh[0].positions[2], [1., 2., 0.]);
        near(mesh[0].normals[0], [0., 0., 1.]);
        let skin = mesh[0].skin.as_ref().unwrap();
        assert_eq!([0, 2].map(|v| skin.most(v)), ["Root", "Head"]);
        let head = &skin.skeleton.bones[skin.skeleton.find("Head").unwrap()];
        near(position_of(&head.world), [0., 1.75, 0.]);

        let library = Library::of(&p);
        let names: Vec<String> = motion::names(&p, &library)
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(names, ["walk", "bikes/ride"]);
        let (clip, _) = motion::find(&p, &library, "walk", None).unwrap();
        assert_eq!((clip.seconds, clip.intervals), (1., 30));
        let bones = motion::pose(&skin.skeleton, Some(&clip), 0.);
        let worlds: Vec<Matrix> = bones.iter().map(|b| b.world).collect();
        near(skin.pose(0, &worlds).0, mesh[0].positions[0]);
        let bones = motion::pose(&skin.skeleton, Some(&clip), 1.);
        // It goes up, and stays where it is.
        near(position_of(&bones[1].world), [0., 1.5, 0.]);

        let cj = p.mesh(model(&p, "cj")).unwrap();
        let what: Vec<&str> = cj.iter().map(|c| c.visual.as_str()).collect();
        assert_eq!(what, ["head", "hands", "vest", "jeans", "sneaker"]);
        near(cj[2].positions[2], [1., 2., 0.]);
        let vest = cj[2].texture.as_deref().unwrap();
        assert_eq!(vest, "PLAYER.IMG|player_torso/torso+PLAYER.IMG|vest/vest");
        assert_eq!(p.texture(vest, None).unwrap().0.rgba[0], 104);
        let vest = p.mesh(model(&p, "vest")).unwrap();
        assert_eq!(vest[0].texture, cj[2].texture);

        let run = convert::sample::run(&dir);
        for (name, kind) in [
            ("male01", "character"),
            ("colt45", "weapon"),
            ("landstal", "vehicle"),
            ("cj", "character"),
        ] {
            let m = model(&p, name);
            let clips = if name == "male01" {
                json!(["walk"])
            } else {
                json!([])
            };
            let o = convert::options(&p, m, &json!({ "clips": clips }));
            assert_eq!(o.name, format!("gta_{name}"));
            let made = convert::export(&p, m, &o, Some(&run)).unwrap();
            assert_eq!(
                (made.kind, made.clips.len()),
                (kind, (name == "male01") as usize)
            );
        }
    }

    #[test]
    fn the_map_has_parts_and_hours() {
        let dir = Folder::new("gta-map");
        let mut s = Session::open(&sample::write(&dir)).unwrap();
        assert_eq!(
            (s.status("x")["map"].as_str(), &s.status("x")["hour"]),
            (Some("lae"), &json!(12))
        );
        let g = s.package.guest.clone().unwrap();
        let places: Vec<String> = g.places().into_iter().map(|p| p.id).collect();
        assert_eq!(
            places,
            [
                "countryn",
                "lae",
                "lae#interiors",
                "lod-la",
                "lod-country",
                "lod-all"
            ]
        );
        let what = |s: &Session| -> Vec<(String, bool)> {
            let all = s.package.instances().unwrap();
            all.into_iter().map(|i| (i.name, i.fixed)).collect()
        };
        let own = |n: &str| (n.to_owned(), false);
        let seen = |n: &str| (n.to_owned(), true);
        let day = [
            seen("COUNTRYN:1"),
            own("LAE:0"),
            own("lae_stream0:0"),
            own("lae_stream0:1"),
            seen("water"),
        ];
        assert_eq!(what(&s), day);
        s.set_hour(22).unwrap();
        assert_eq!(what(&s)[2], own("LAE:2"));
        assert!(s.set_hour(24).is_err());
        s.set_hour(12).unwrap();
        let all = s.package.instances().unwrap();
        near(position_of(&all[1].matrix), [2490., 10., 1680.]);
        // Turned a quarter to the left, seen from above.
        near(
            [all[3].matrix[0], all[3].matrix[1], all[3].matrix[2]],
            [0., 0., -1.],
        );

        let scene = Scene::build(&s.package, None).unwrap();
        let count = |l: Layer| scene.items.iter().filter(|i| i.layer == l).count();
        assert_eq!([Layer::World, Layer::Props].map(count), [2, 3]);
        near(scene.min, [2480., 10., 1680.]);
        let water = s.package.mesh(s.package.resolve(WATER).unwrap()).unwrap();
        // The sea goes on further than is shown.
        near(water[0].positions[0], [2000., 0., 1800.]);
        assert_eq!((water[0].positions.len(), water[0].triangles.len()), (4, 2));
        assert_eq!(water[0].triangles[0], [0, 1, 2]);

        // What is seen from far away has its texture from what is near.
        let far = s
            .package
            .mesh(s.package.resolve("lodbox").unwrap())
            .unwrap();
        assert_eq!(far[0].texture.as_deref(), Some("GTA3.IMG|shared/wall"));

        s.go("lae#interiors").unwrap();
        assert_eq!(what(&s), [own("LAE:3")]);
        s.go("lod-all").unwrap();
        assert_eq!(what(&s).len(), 4);
        assert!(s.go("nowhere").is_err());
    }

    #[test]
    fn things_are_moved_added_and_taken_away() {
        let dir = Folder::new("gta-edits");
        let root = sample::write(&dir);
        let list = root.join("DATA/MAPS/LA/LAE.IPL");
        let before = std::fs::read_to_string(&list).unwrap();
        let mut s = Session::open(&root).unwrap();
        s.edit(&json!({ "op": "moveInstance", "instance": "LAE:0", "position": [2491, 10, 1680] }))
            .unwrap();
        assert_eq!(s.dirty(), ["DATA/MAPS/LA/LAE.IPL"]);
        // One that shares what is far away leaves it, and says so.
        let op = json!({ "op": "moveInstance", "placedIndex": 2, "position": [2501, 10, 1690], "yaw": 90 });
        let answer = s.edit(&op).unwrap();
        assert_eq!(answer["warnings"].as_array().unwrap().len(), 1);
        for bad in [
            json!({ "op": "moveInstance", "placedIndex": 0, "position": [0, 0, 0] }),
            json!({ "op": "moveInstance", "placedIndex": 1, "scale": 2 }),
            json!({ "op": "deleteInstance", "instance": "water" }),
            json!({ "op": "placeInstance", "model": "male01", "position": [0, 0, 0] }),
            json!({ "op": "placeInstance", "model": "landstal", "position": [0, 0, 0] }),
            json!({ "op": "addPoint", "name": "x" }),
        ] {
            assert!(s.edit(&bad).is_err(), "{bad}");
        }
        let op = json!({ "op": "placeInstance", "model": "crate", "position": [2489, 10, 1680] });
        assert_eq!(s.edit(&op).unwrap()["newInstance"], "LAE:5");
        let op = json!({ "op": "duplicateInstance", "instance": "lae_stream0:1", "position": [2520, 10, 1690] });
        assert_eq!(s.edit(&op).unwrap()["newInstance"], "lae_stream0:2");
        s.edit(&json!({ "op": "deleteInstance", "instance": "LAE:0" }))
            .unwrap();

        let written = s.save(None).unwrap();
        assert_eq!(written.len(), 3);
        let text = std::fs::read_to_string(&list).unwrap();
        let rows: Vec<&str> = text.split("\r\n").collect();
        // The first thing went with what stood for it.
        assert!(rows[2].starts_with("102, nightbox"));
        assert_eq!(rows[5], "103, crate, 0, 2489, -1680, 10, 0, 0, 0, 1, -1");
        assert_eq!(rows[6..], ["end", "cull", "1, 2, 3", "end", ""]);
        let copy = |n: &str| std::fs::read(root.join("MODELS").join(n)).unwrap();
        assert!(copy("GTA3.IMG") == copy("GTA3_1.IMG"));

        let t = Session::open(&root).unwrap();
        let all = t.package.instances().unwrap();
        let names: Vec<&str> = all.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "COUNTRYN:1",
                "LAE:3",
                "lae_stream0:0",
                "lae_stream0:1",
                "lae_stream0:2",
                "water"
            ]
        );
        near(position_of(&all[2].matrix), [2501., 10., 1690.]);
        near(
            [all[2].matrix[0], all[2].matrix[1], all[2].matrix[2]],
            [0., 0., -1.],
        );
        let d = t.package.bytes("GTA3.IMG/lae_stream0.ipl").unwrap();
        let far = |i: usize| files::number(&d, 76 + i * 40 + 36);
        assert_eq!([0, 1, 2].map(far), [2, 2, -1]);
        assert_eq!(files::word(&d, 60), 76 + 120);
        assert_eq!(d[196..200], *b"cars");

        while s.undo().is_ok() {}
        s.save(None).unwrap();
        assert_eq!(std::fs::read_to_string(&list).unwrap(), before);
        let world = &sample::files()[0].1;
        assert!(copy("GTA3.IMG") == *world);
    }

    #[test]
    fn models_are_changed_in_their_archive() {
        let dir = Folder::new("gta-models");
        let root = sample::write(&dir);
        let alone = root.join("MODELS/GTA3.IMG");
        let mut s = Session::open(&alone).unwrap();
        assert!(s.package.is_zdb && s.package.instances().is_err());
        let mesh = s.package.mesh(model(&s.package, "box")).unwrap();
        let at = mesh[0].offset;
        let op = json!({ "op": "setVertices", "model": "box", "geometryOffset": at,
            "vertices": [{ "i": 3, "position": [2, 3, 0], "uv": [0.5, 1], "color": [64, 64, 0, 128] }] });
        s.edit(&op).unwrap();
        let mesh = s.package.mesh(model(&s.package, "box")).unwrap();
        near(mesh[0].positions[3], [2., 3., 0.]);
        assert_eq!(mesh[0].uvs[3], [0.5, 1.]);
        assert_eq!(mesh[0].colors.as_ref().unwrap()[3], [64, 64, 0, 128]);
        near(mesh[0].positions[2], [-1., 2., 0.]);

        // A person's vertices are moved where they stand.
        let op = json!({ "op": "transformVertices", "model": "male01", "translate": [0, 0.5, 0] });
        s.edit(&op).unwrap();
        let mesh = s.package.mesh(model(&s.package, "male01")).unwrap();
        near(mesh[0].positions[2], [1., 2.5, 0.]);
        s.edit(&json!({ "op": "tintVertexColors", "model": "box", "multiply": [0.5, 1, 1] }))
            .unwrap();
        s.edit(
            &json!({ "op": "moveFrame", "model": "landstal", "frame": 5, "position": [-2, 2, 0] }),
        )
        .unwrap();
        let op = json!({ "op": "setMaterial", "model": "box", "geometry": 0, "material": 0, "color": [255, 0, 0, 100], "texture": "own" });
        s.edit(&op).unwrap();
        let about = s.describe_model("box", None).unwrap();
        assert_eq!(about["parts"]["materials"][0]["texture"], "own");
        assert_eq!(about["parts"]["textures"].as_array().unwrap().len(), 2);
        assert_eq!(about["chunks"][0]["blend"], true);
        for bad in [
            json!({ "op": "transformVertices", "model": "box", "scale": [-1, 1, 1] }),
            json!({ "op": "transformVertices", "model": "box", "translate": [100, 0, 0] }),
            json!({ "op": "setMaterial", "model": "box", "geometry": 0, "material": 0, "texture": "none" }),
            json!({ "op": "setMaterial", "model": "box", "geometry": 0, "material": 7, "color": [1, 2, 3, 4] }),
            json!({ "op": "moveFrame", "model": "landstal", "frame": 50, "position": [0, 0, 0] }),
        ] {
            assert!(s.edit(&bad).is_err(), "{bad}");
        }
        let op = json!({ "op": "retexture", "model": "box", "from": "own", "to": "wall" });
        s.edit(&op).unwrap();
        assert!(s.edit(&op).is_err());
        let all = s.package.textures_for(Some(model(&s.package, "box")));
        assert_eq!(
            (all.len(), all[1].namespace.as_str()),
            (2, "GTA3.IMG|shared")
        );
        let expected = [
            "GTA3.IMG/box.dff",
            "GTA3.IMG/landstal.dff",
            "GTA3.IMG/male01.dff",
        ];
        assert_eq!(s.dirty(), expected);
        s.save(None).unwrap();
        let t = Session::open(&alone).unwrap();
        let mesh = t.package.mesh(model(&t.package, "box")).unwrap();
        near(mesh[0].positions[3], [2., 3., 0.]);
        while s.undo().is_ok() {}
        s.save(None).unwrap();
        assert!(std::fs::read(&alone).unwrap() == sample::files()[0].1);
    }

    #[test]
    fn a_disc_image_is_patched() {
        let dir = Folder::new("gta-disc");
        let iso = dir.0.join("game.iso");
        std::fs::write(&iso, disc::sample::disc(&sample::files())).unwrap();
        let mut s = Session::open(&iso).unwrap();
        s.edit(&json!({ "op": "deleteInstance", "instance": "lae_stream0:1" }))
            .unwrap();
        s.edit(
            &json!({ "op": "moveInstance", "instance": "LAE:0", "position": [2495.5, 10, 1680] }),
        )
        .unwrap();
        let to = dir.0.join("new.iso");
        let made = s.save_disc(None, &to).unwrap();
        let names: Vec<&str> = made.files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "DATA/MAPS/LA/LAE.IPL",
                "MODELS/GTA3.IMG",
                "MODELS/GTA3_1.IMG"
            ]
        );
        let t = Session::open(&to).unwrap();
        let all = t.package.instances().unwrap();
        assert_eq!(all.len(), 4);
        near(position_of(&all[1].matrix), [2495.5, 10., 1680.]);
        let same = |n: &str| crate::store::read(&to.join("MODELS").join(n)).unwrap();
        assert!(same("GTA3.IMG") == same("GTA3_1.IMG"));
        assert!(same("PLAYER.IMG") == sample::files()[2].1);
    }

    #[test]
    fn a_larger_file_goes_to_the_end_of_its_archive() {
        let dir = Folder::new("gta-img");
        let path = dir.0.join("A.IMG");
        let small = vec![7; 100];
        std::fs::write(
            &path,
            sample::archive(&[("a.dff", small.clone()), ("b.dff", small)]),
        )
        .unwrap();
        let a = Img::open(&path).unwrap();
        let (len, parts) = a.parts(&[("A.DFF", &[1; 3000])]).unwrap();
        assert_eq!((len, parts[0].0, parts[1].0), (5 * 2048, 3 * 2048, 8));
        let content = Content::Patched {
            from: path.clone(),
            len,
            parts,
        };
        let to = dir.0.join("B.IMG");
        crate::safe_file::write_content(&to, &content, false).unwrap();
        let b = Img::open(&to).unwrap();
        let d = b.read(b.find("a.dff").unwrap()).unwrap();
        assert!(d.len() == 4096 && d[..3000] == [1; 3000] && d[3000..] == [0; 1096]);
        assert_eq!(b.read(&b.entries[1]).unwrap()[..100], [7; 100]);
        assert!(!a.is_like(&b));
    }
}
