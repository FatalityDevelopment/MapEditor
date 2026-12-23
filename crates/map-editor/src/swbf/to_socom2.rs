//! Battlefront's soldiers, weapons and objects for SOCOM II. They look along Z, a weapon too, and are measured in
//! metres; SOCOM II's look the other way, and its weapons along X.

use std::sync::Arc;

use crate::{
    Res,
    convert::{
        Made,
        socom2::{Options, Templates},
        to_socom2::{Source, export},
    },
    guest::Guest,
    matrix::{Matrix, Vec3, apply, apply_direction, multiply, position_of, turn},
    zipper::{
        character::{Skeleton, Skin},
        model::Chunk,
        package::{Model, ModelKind},
    },
};

use super::Swbf;

/// SOCOM II's units in a metre.
const METRE: f32 = 10.4;

/// Battlefront's bones and SOCOM II's. The first of several is what the soldier's sits on.
const BONES: [(&str, &str); 24] = [
    ("bone_pelvis", "hips"),
    ("DummyRoot", "hips"),
    ("bone_root", "hips"),
    ("bone_a_spine", "spinelo"),
    ("bone_b_spine", "spinelo"),
    ("bone_ribcage", "spinehi"),
    ("bone_neck", "neck"),
    ("bone_head", "head"),
    ("bone_r_clavicle", "rscap"),
    ("bone_r_upperarm", "rbicep"),
    ("bone_r_forearm", "rforearm"),
    ("bone_r_hand", "rhand"),
    ("hp_weapons", "rhand"),
    ("bone_l_clavicle", "lscap"),
    ("bone_l_upperarm", "lbicep"),
    ("bone_l_forearm", "lforearm"),
    ("bone_l_hand", "lhand"),
    ("bone_r_thigh", "rthigh"),
    ("bone_r_calf", "rcalf"),
    ("bone_r_foot", "rfoot"),
    ("bone_r_toe", "rtoe"),
    ("bone_l_thigh", "lthigh"),
    ("bone_l_calf", "lcalf"),
    ("bone_l_foot", "lfoot"),
];
const TOE: (&str, &str) = ("bone_l_toe", "ltoe");

/// A mesh turned, and its bones with it.
fn turned(mesh: &mut [Chunk], by: &Matrix) {
    let mut bones: Option<Arc<Skeleton>> = None;
    for c in mesh {
        c.positions.iter_mut().for_each(|p| *p = apply(by, *p));
        let normals = c.normals.iter_mut();
        normals.for_each(|n| *n = apply_direction(by, *n));
        if let Some(skin) = &c.skin {
            let skeleton = bones.get_or_insert_with(|| {
                let mut s = (*skin.skeleton).clone();
                for b in &mut s.bones {
                    b.world = multiply(by, &b.world);
                    if b.parent.is_none() {
                        b.local = b.world;
                    }
                }
                Arc::new(s)
            });
            // Where a vertex is in its bone's space stays.
            c.skin = Some(Arc::new(Skin {
                skeleton: skeleton.clone(),
                vertices: skin.vertices.clone(),
            }));
        }
    }
}

impl Swbf {
    pub(super) fn make_socom2(&self, m: &Model, t: &Templates, o: &Options) -> Res<Made> {
        if m.index >= self.index.models.len() {
            return Err("The ground of a map is not a model SOCOM II can load.".into());
        }
        if !o.clips.is_empty() {
            return Err(
                "The animations of Battlefront are not known, so none can be exported.".into(),
            );
        }
        let bones = self.bones(m.index).map(|b| b.skeleton);
        let own = bones
            .as_ref()
            .filter(|s| m.kind == ModelKind::Character && s.find("bone_pelvis").is_some());
        let kind = match m.kind {
            ModelKind::Character if own.is_some() => "character",
            ModelKind::Weapon => "weapon",
            _ => "prop",
        };
        let by = turn([0., 1., 0.], if kind == "weapon" { 90. } else { 180. });
        let mut mesh = self.draw(m.index)?;
        turned(&mut mesh, &by);

        let mut scale = METRE;
        if let Some(own) = own {
            let body = t.body()?;
            let tall = |s: &Skeleton, head: &str, toe: &str| {
                let y = |n: &str| s.find(n).map(|i| s.bones[i].world[13]);
                Some(y(head)? - y(toe)?)
            };
            let theirs = tall(&body.skeleton, "head", "ltoe").or_else(|| {
                // A soldier without toes is measured to the foot.
                tall(&body.skeleton, "head", "lfoot")
            });
            let ratio = theirs.zip(tall(own, "bone_head", "bone_l_toe"));
            let ratio = ratio.map(|(a, b)| a / b);
            scale = ratio.filter(|r| r.is_finite() && *r > 0.).unwrap_or(METRE);
        }
        let mut points: Vec<(String, Vec3)> = Vec::new();
        if kind == "weapon"
            && let Some(bones) = &bones
            && let Some(i) = bones.find("hp_fire")
        {
            let at = apply(&by, position_of(&bones.bones[i].world));
            points.push(("firepoint".into(), at));
        }
        let all = || BONES.iter().chain([&TOE]).filter(|_| kind == "character");
        let mut anchors: Vec<(String, String)> = Vec::new();
        for (name, to) in all() {
            if !anchors.iter().any(|a| a.0 == *to) {
                anchors.push(((*to).to_owned(), (*name).to_owned()));
            }
        }
        let source = Source {
            mesh,
            kind,
            scale,
            bones: all()
                .map(|(name, to)| (name.to_lowercase(), (*to).to_owned()))
                .collect(),
            anchors,
            points,
            clips: Vec::new(),
            texture: Box::new(|name| Guest::texture(self, name, Some(&m.archive))),
            warnings: Vec::new(),
        };
        export(&source, t, o)
    }
}
