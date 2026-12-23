//! San Andreas' people, weapons, cars and objects for SOCOM II. People already look the way SOCOM II's do, and the
//! bones of their limbs run along them as its do.

use crate::{
    Res,
    convert::{
        Made,
        socom2::{Options, Templates},
        to_socom2::{Source, export},
    },
    guest::Guest,
    matrix::{Vec3, multiply, position_of},
    zipper::{
        character::Skeleton,
        package::{Model, ModelKind},
    },
};

use super::{Gta, clump::Clump, placed::UP};

/// SOCOM II's units in a metre.
const METRE: f32 = 10.4;
/// San Andreas' bones and SOCOM II's.
const BONES: [(&str, &str); 38] = [
    ("Pelvis", "hips"),
    ("Root", "hips"),
    ("Ripped", "hips"),
    ("Spine", "spinelo"),
    ("Spine 1", "spinelo"),
    ("Belly", "spinelo"),
    ("Spine1", "spinehi"),
    ("Spine 2", "spinehi"),
    ("L breast", "spinehi"),
    ("R breast", "spinehi"),
    ("Neck", "neck"),
    ("Head", "head"),
    ("Jaw", "head"),
    ("L Brow", "head"),
    ("R Brow", "head"),
    ("Bip01 R Clavicle", "rscap"),
    ("R UpperArm", "rbicep"),
    ("R ForeArm", "rforearm"),
    ("R Hand", "rhand"),
    ("R Finger", "rhand"),
    ("R Finger01", "rhand"),
    ("Bip01 L Clavicle", "lscap"),
    ("L UpperArm", "lbicep"),
    ("L ForeArm", "lforearm"),
    ("L Hand", "lhand"),
    ("L Finger", "lhand"),
    ("L Finger01", "lhand"),
    ("R Thigh", "rthigh"),
    ("R Calf", "rcalf"),
    ("R Foot", "rfoot"),
    ("R Toe0", "rtoe"),
    ("L Thigh", "lthigh"),
    ("L Calf", "lcalf"),
    ("L Foot", "lfoot"),
    ("L Toe0", "ltoe"),
    ("Bip01 Spine", "spinelo"),
    ("Bip01 Spine1", "spinehi"),
    ("Bip01 Pelvis", "hips"),
];

impl Gta {
    pub(super) fn make_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        if m.index >= self.shelf.models.len() {
            return Err("The water of the map is not a model SOCOM II can load.".into());
        }
        let own = self.skeleton(m);
        let kind = match m.kind {
            _ if self.shelf.is_car(m) => "vehicle",
            ModelKind::Character if own.is_some() => "character",
            ModelKind::Weapon => "weapon",
            _ => "prop",
        };
        let mut scale = METRE;
        if let Some(own) = &own {
            let tall = |s: &Skeleton, head: &str, toe: &str| {
                let y = |n: &str| s.find(n).map(|i| s.bones[i].world[13]);
                Some(y(head)? - y(toe)?)
            };
            let theirs = tall(&t.body()?.skeleton, "head", "ltoe");
            let ratio = theirs.zip(tall(own, "Head", "L Toe0"));
            let ratio = ratio.map(|(a, b)| a / b);
            scale = ratio.filter(|r| r.is_finite() && *r > 0.).unwrap_or(METRE);
        }
        let mut points: Vec<(String, Vec3)> = Vec::new();
        if kind == "weapon" {
            let c = Clump::parse(&self.data(m)?)?;
            let flash = c
                .frames
                .iter()
                .position(|f| f.name.eq_ignore_ascii_case("gunflash"));
            if let Some(i) = flash {
                let at = position_of(&multiply(&UP, &c.worlds()[i]));
                points.push(("firepoint".into(), at));
            }
        }
        let known = self.clips();
        let clip = |n: &String| {
            let found = known.iter().find(|c| c.0.eq_ignore_ascii_case(n));
            found
                .cloned()
                .ok_or_else(|| format!("There is no clip {n}."))
        };
        let clips = o.clips.iter().map(clip).collect::<Res<_>>()?;
        let all = || BONES.iter().filter(|_| kind == "character");
        let has = |name: &str| own.as_ref().is_some_and(|s| s.find(name).is_some());
        let mut anchors: Vec<(String, String)> = Vec::new();
        for (name, to) in all().filter(|b| has(b.0)) {
            if !anchors.iter().any(|a| a.0 == *to) {
                anchors.push(((*to).to_owned(), (*name).to_owned()));
            }
        }
        let source = Source {
            mesh: self.draw(m)?,
            kind,
            scale,
            bones: all()
                .map(|(name, to)| (name.to_lowercase(), (*to).to_owned()))
                .collect(),
            anchors,
            points,
            clips,
            texture: Box::new(|name| self.shelf.texture(name, Some(&m.namespace))),
            warnings: Vec::new(),
        };
        export(&source, t, o)
    }
}
