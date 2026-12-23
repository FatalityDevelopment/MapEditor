//! Effects (`CZANIM.ZAR`): scripts for muzzle flashes, shells, smoke, sounds and what a clip shows in a hand.
//!
//! The tree: `Anim_Sets`, sets with a `Name_Table` and an `Animation_List`, and in that each effect with its
//! `Name_Index_Table` (which of the set's names it uses), its `Node_Ref_List` (objects) and its `Seq_Data`: tracks
//! that run side by side, each 7 words (target, flags, 0, size, 0, 0, 0) and then instructions: an opcode, its length
//! in words times 16 and flags, and its arguments.

use serde_json::{Map, Value, json};

use crate::{
    Res,
    bytes::{f32, put, u16, u32},
};

use super::{edits::Changed, package::Package, zed::Zed};

pub const FILE: &str = "CZANIM.ZAR";

const IF: usize = 0x02;
const ELSEIF: usize = 0x03;
const ELSE: usize = 0x04;
const ENDIF: usize = 0x05;
const WHILE: usize = 0x27;
const END_WHILE: usize = 0x28;
const FOR_CHILDREN: usize = 0x29;
const END_FOR_CHILDREN: usize = 0x2A;
const CALL: usize = 0x2D;
const TRACK: usize = 28;

/// The opcodes' names, from the game's own table.
const NAMES: [&str; 0x59] = [
    "Reserved",
    "QUAD_ALIGN",
    "IF",
    "ELSEIF",
    "ELSE",
    "ENDIF",
    "OBJECT_MAKE_WORLDCHILD",
    "NODE_ACTIVE",
    "NODE_RENDERED",
    "RANGE_TEST",
    "RANDOM_WEIGHT",
    "FAIL",
    "ANIM_HEALTH",
    "ANIM_LOD",
    "LOOP",
    "WAIT",
    "OBJECT_BLENDMODE",
    "OBJECT_ACTIVE_STATE",
    "OBJECT_TRANSLATE_STATE",
    "OBJECT_ROTATE_STATE",
    "OBJECT_AIM",
    "OBJECT_MOTION",
    "OBJECT_MOTION_FROM_TO",
    "WHEEL_MOTION",
    "SCROLL_MOTION",
    "OBJECT_OPACITY_FROM_TO",
    "OBJECT_MOTION_SI_SCRIPT",
    "PARTICLE_SOURCE",
    "CAMERA",
    "DESTRUCTION_SOURCE",
    "SOUND",
    "UPDATE_SHADOW_MAP_LIGHTING",
    "LIGHT",
    "BLUR3D",
    "IRIS_EFFECT",
    "SCALE_COLOR",
    "TRUE_COLOR_SCALE",
    "RIPPLE",
    "RIPPLE_NODE_GROUP",
    "WHILE",
    "END_WHILE",
    "FOR_CHILDREN",
    "END_FOR_CHILDREN",
    "EXPRESSION",
    "BREAK",
    "CALL_ANIMATION",
    "STOP_ANIMATION",
    "PAUSE_ANIMATION",
    "RESUME_ANIMATION",
    "INVALIDATE_ANIMATION",
    "CALL_SEQUENCE",
    "STOP_SEQUENCE",
    "DEBUG",
    "OBJECT_ADD_CHILD",
    "OBJECT_DELETE_CHILD",
    "MESSAGE",
    "TIMER",
    "FIRE_WEAPON",
    "REMOVE_SATCHELS",
    "RESET_BODY_PARTS",
    "BODY_FALL_ON_MATERIAL_SOUND",
    "VALVE",
    "VBIT",
    "VWATCH",
    "DYNAMICS_RELEASE_CAMERA",
    "DYNAMICS_ACQUIRE_CAMERA",
    "CAMERA_INDOORS",
    "SET_CAMERA_REGION_TEST",
    "GET_CAMERA_REGION_TEST",
    "CAMERA_PARAMS",
    "CAMERA_3RD_PERSON",
    "CAMERA_SHAKE",
    "PLAYER_INDOORS",
    "PLAYER_CONTROLS",
    "IS_PLAYER_NODE",
    "WIND",
    "HUD_ON",
    "HUD_OFF",
    "HUD_LETTERBOX_ON",
    "HUD_LETTERBOX_OFF",
    "HUD_TRIGGER_MISSION_CAM",
    "HUD_START_DEFUSE_TIMER",
    "HUD_STOP_DEFUSE_TIMER",
    "HUD_TRIGGER_POPUP",
    "NVG_NOISE",
    "START_IMAGE_RECORDER",
    "STOP_IMAGE_RECORDER",
    "EXECUTE_ACTION",
    "REMOVE_DECALS",
];

/// How an argument is stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Float,
    Int,
    Short,
    /// An object by its number: one byte.
    Object,
    /// One of the effect's names by its number: one byte.
    Name,
    Vector,
    /// Some bits of a 16-bit integer.
    Bit(u16),
    /// A 16-bit integer that is 1 for true.
    Flag,
}

impl Kind {
    fn size(self) -> usize {
        match self {
            Kind::Float | Kind::Int => 4,
            Kind::Short | Kind::Bit(_) | Kind::Flag => 2,
            Kind::Vector => 12,
            Kind::Object | Kind::Name => 1,
        }
    }
}

/// An argument that is understood: where it is from the instruction's start.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub at: usize,
    pub kind: Kind,
    /// Changing it would change what the instructions after it are.
    pub fixed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Argument {
    Float(f32),
    Int(i32),
    Text(String),
    Vector([f32; 3]),
    Flag(bool),
}

impl Argument {
    pub fn json(&self) -> Value {
        match self {
            Argument::Float(v) => json!(v),
            Argument::Int(v) => json!(v),
            Argument::Text(v) => json!(v),
            Argument::Vector(v) => json!(v),
            Argument::Flag(v) => json!(v),
        }
    }

    pub fn number(&self) -> Option<f32> {
        match self {
            Argument::Float(v) => Some(*v),
            Argument::Int(v) => Some(*v as f32),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub op: usize,
    pub flags: u16,
    /// Where it is in the script, which edits name it by.
    pub at: usize,
    /// How deep it is in conditions and loops.
    pub depth: usize,
    /// Whether it is one of the conditions of the IF, ELSEIF or WHILE before it.
    pub condition: bool,
    pub words: Vec<u32>,
    pub fields: Vec<(Field, Argument)>,
}

impl Instruction {
    pub fn name(&self) -> String {
        op_name(self.op)
    }

    pub fn get(&self, field: &str) -> Option<&Argument> {
        self.fields
            .iter()
            .find(|(f, _)| f.name == field)
            .map(|(_, a)| a)
    }

    pub fn text(&self, field: &str) -> Option<&str> {
        match self.get(field)? {
            Argument::Text(t) => Some(t),
            _ => None,
        }
    }

    pub fn number(&self, field: &str) -> Option<f32> {
        self.get(field)?.number()
    }

    pub fn vector(&self, field: &str) -> Option<[f32; 3]> {
        match self.get(field)? {
            Argument::Vector(v) => Some(*v),
            _ => None,
        }
    }

    pub fn is(&self, field: &str) -> bool {
        self.get(field) == Some(&Argument::Flag(true))
    }
}

pub fn op_name(op: usize) -> String {
    match NAMES.get(op) {
        Some(n) => (*n).to_owned(),
        None => format!("OP_{op:X}"),
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub target: String,
    pub flags: u32,
    pub instructions: Vec<Instruction>,
}

#[derive(Clone, Default, Debug)]
pub struct Effect {
    pub name: String,
    pub set: String,
    /// The names it uses; the second is its own.
    pub names: Vec<String>,
    /// The objects it is about: name, flags, and which of them it is under.
    pub objects: Vec<(String, u8, u8)>,
    /// The record of its script.
    pub script: Option<usize>,
    pub tracks: Vec<Track>,
}

impl Effect {
    fn object(&self, i: u8) -> String {
        match i {
            0 => "none".into(),
            0xF9 => "self".into(),
            0xFA => "owner".into(),
            _ => match self.objects.get(i as usize) {
                Some((n, ..)) => n.clone(),
                None => format!("#{i}"),
            },
        }
    }

    fn named(&self, i: usize) -> String {
        let name = self.names.get(i).cloned();
        name.unwrap_or_else(|| format!("#{i}"))
    }

    pub fn instructions(&self) -> impl Iterator<Item = &Instruction> {
        self.tracks.iter().flat_map(|t| &t.instructions)
    }

    /// The effects it starts, each once.
    pub fn starts(&self) -> Vec<&str> {
        let mut out = Vec::new();
        for i in self.instructions().filter(|i| i.op == CALL) {
            if let Some(n) = i.text("animation").filter(|n| !out.contains(n)) {
                out.push(n);
            }
        }
        out
    }

    /// The objects it turns on (true) or off, in order.
    pub fn switches(&self) -> impl Iterator<Item = (&str, bool)> {
        self.instructions()
            .filter(|i| i.op == 0x11)
            .filter_map(|i| Some((i.text("object")?, i.is("active"))))
    }

    /// The package's models among its names.
    pub fn models(&self, p: &Package) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for m in self.names.iter().skip(2).filter_map(|n| p.resolve(n)) {
            if !out.contains(&m.name) {
                out.push(m.name.clone());
            }
        }
        out
    }

    fn read(&mut self, script: &[u8]) {
        let word = |at: usize| u32(script, at).unwrap_or_default();
        let mut at = 0;
        while at + TRACK <= script.len() {
            let size = word(at + 12) as usize;
            if size < TRACK || at + size > script.len() {
                break;
            }
            let target = self.named(word(at) as usize);
            let instructions = self.track(script, at + TRACK, at + size);
            self.tracks.push(Track {
                target,
                flags: word(at + 4),
                instructions,
            });
            at += size;
        }
    }

    fn track(&self, d: &[u8], mut at: usize, end: usize) -> Vec<Instruction> {
        let mut out = Vec::new();
        let (mut depth, mut conditions) = (0usize, Vec::new());
        while at + 4 <= end {
            while conditions.last().is_some_and(|c| at >= *c) {
                conditions.pop();
            }
            let Ok((op, length, whole)) = instruction(d, at) else {
                break;
            };
            if at + whole > end {
                break;
            }
            if matches!(op, ELSEIF | ELSE | ENDIF | END_WHILE | END_FOR_CHILDREN) {
                depth = depth.saturating_sub(1);
            }
            let fields = fields(op, d, at, length);
            out.push(Instruction {
                op,
                flags: u16(d, at + 2).unwrap_or_default() & 0xF,
                at,
                depth: depth + conditions.len(),
                condition: !conditions.is_empty(),
                words: (0..length / 4)
                    .map(|k| u32(d, at + k * 4).unwrap_or_default())
                    .collect(),
                fields: fields
                    .into_iter()
                    .map(|f| (f, self.argument(d, at + f.at, f.kind)))
                    .collect(),
            });
            if matches!(op, IF | ELSEIF | ELSE | WHILE | FOR_CHILDREN) {
                depth += 1;
            }
            if length != whole || has_conditions(op) {
                conditions.push(at + whole);
            }
            at += length;
        }
        out
    }

    fn argument(&self, d: &[u8], at: usize, kind: Kind) -> Argument {
        let float = |at: usize| f32(d, at).unwrap_or_default();
        let short = || u16(d, at).unwrap_or_default();
        match kind {
            Kind::Float => Argument::Float(float(at)),
            Kind::Int => Argument::Int(u32(d, at).unwrap_or_default() as i32),
            Kind::Short => Argument::Int(short() as i32),
            Kind::Object => Argument::Text(self.object(d[at])),
            Kind::Name => Argument::Text(self.named(d[at] as usize)),
            Kind::Vector => Argument::Vector([0, 4, 8].map(|k| float(at + k))),
            Kind::Bit(mask) => Argument::Flag(short() & mask != 0),
            Kind::Flag => Argument::Flag(short() == 1),
        }
    }
}

fn has_conditions(op: usize) -> bool {
    matches!(op, IF | ELSEIF | WHILE)
}

/// An instruction's opcode, its own bytes, and those with its conditions, which follow as instructions.
fn instruction(d: &[u8], at: usize) -> Res<(usize, usize, usize)> {
    let (op, whole) = (u16(d, at)? as usize, (u16(d, at + 2)? as usize >> 4) * 4);
    if whole == 0 || at + whole > d.len() {
        return Err(format!("There is no instruction at {at}."));
    }
    let own = if has_conditions(op) {
        whole.min(8)
    } else {
        whole
    };
    Ok((op, own, whole))
}

/// The arguments of an instruction that are understood, as the game reads them. Some depend on its own flags.
fn fields(op: usize, d: &[u8], start: usize, length: usize) -> Vec<Field> {
    use Kind::*;
    let short = |at: usize| u16(d, start + at).unwrap_or_default();
    let mut out = Vec::new();
    let mut add = |name, at: usize, kind: Kind| {
        if at + kind.size() <= length {
            out.push(Field {
                name,
                at,
                kind,
                fixed: false,
            });
        }
    };
    match op {
        0x0A => add("weight", 4, Float),
        0x0E => {
            let flags = short(4);
            if flags & 1 != 0 {
                add("count", 8, Int);
            }
            if flags & 2 != 0 {
                add("seconds", 8, Float);
            }
            add("flags", 4, Int);
        }
        0x0F => {
            let flags = short(4);
            let frames = flags & 0x10 != 0;
            let kind = if frames { Int } else { Float };
            add("flags", 4, Short);
            add(if frames { "frames" } else { "seconds" }, 8, kind);
            if flags & 0x20 != 0 {
                add("random", 0xC, kind);
            }
        }
        0x11 => {
            add("object", 6, Object);
            add("active", 4, Flag);
        }
        0x12 | 0x13 => {
            add("flags", 4, Short);
            add("object", 6, Object);
            if d.get(start + 7).is_some_and(|b| *b != 0) {
                add("reference", 7, Object);
            }
            add(if op == 0x13 { "euler" } else { "offset" }, 8, Vector);
        }
        0x16 => {
            add("flags", 4, Short);
            add("object", 6, Object);
            add("duration", 0x34, Float);
            // What it does to the size may be behind its own words.
            let at = short(0x30) as usize;
            if short(4) & 0x200 != 0 && at > 0 && start + at + 36 <= d.len() {
                for (name, more) in [("scaleStart", 0), ("scaleEnd", 12), ("scaleRate", 24)] {
                    out.push(Field {
                        name,
                        at: at + more,
                        kind: Vector,
                        fixed: false,
                    });
                }
            }
        }
        0x20 => {
            add("flags", 4, Short);
            add("object", 6, Object);
            add("color", 0x20, Vector);
            add("range", 0x2C, Float);
            add("time", 0x3C, Float);
        }
        CALL => {
            add("flags", 4, Short);
            add("object", 6, Object);
            add("animation", 7, Name);
            add("waitForEnd", 4, Bit(0x200));
        }
        0x32 | 0x33 => add("sequence", 4, Int),
        IF | ELSEIF | WHILE => {
            add("terms", 4, Int);
            out.iter_mut().for_each(|f| f.fixed = true);
        }
        _ => {}
    }
    out
}

pub fn parse(z: &Zed) -> Res<Vec<Effect>> {
    let sets = z
        .nodes
        .iter()
        .position(|n| n.name == "Anim_Sets")
        .ok_or("The file has no effects.")?;
    let mut out = Vec::new();
    for set in z.children(sets) {
        let names: Vec<String> = z
            .child(set, "Name_Table")
            .map(|t| z.children(t))
            .unwrap_or_default()
            .into_iter()
            .map(|n| z.nodes[n].name.clone())
            .collect();
        let Some(list) = z.child(set, "Animation_List") else {
            continue;
        };
        for a in z.children(list) {
            let part = |name: &str| {
                let at = z.child(a, name);
                at.map_or(&[][..], |c| &z.nodes[c].data)
            };
            let mut e = Effect {
                name: z.nodes[a].name.clone(),
                set: z.nodes[set].name.clone(),
                script: z.child(a, "Seq_Data"),
                ..Effect::default()
            };
            let used = part("Name_Index_Table").as_chunks::<2>().0;
            e.names = used
                .iter()
                .map(|i| {
                    let i = u16::from_le_bytes(*i) as usize;
                    names.get(i).cloned().unwrap_or_else(|| format!("#{i}"))
                })
                .collect();
            let objects = part("Node_Ref_List").as_chunks::<8>().0;
            e.objects = objects
                .iter()
                .map(|o| (e.named(o[1] as usize), o[2], o[3]))
                .collect();
            e.read(part("Seq_Data"));
            out.push(e);
        }
    }
    Ok(out)
}

/// The package's own effects.
pub fn of(p: &Package) -> Res<Vec<Effect>> {
    parse(p.file(FILE)?.zed()?)
}

pub fn find<'a>(all: &'a [Effect], name: &str) -> Option<&'a Effect> {
    all.iter().find(|e| e.name.eq_ignore_ascii_case(name))
}

/// Sets one argument of the instruction at `at`: a number, three, or true or false. A script keeps its length.
pub fn set_field(script: &mut [u8], at: usize, field: &str, value: &Value) -> Res<()> {
    let (op, length, _) = instruction(script, at)?;
    let f = fields(op, script, at, length)
        .into_iter()
        .find(|f| f.name == field)
        .ok_or_else(|| format!("{} has no \"{field}\".", op_name(op)))?;
    if f.fixed {
        return Err(format!(
            "\"{field}\" says how the script goes on, so it cannot be changed."
        ));
    }
    let at = at + f.at;
    let float = |v: &Value| {
        let v = v.as_f64().map(|v| v as f32).filter(|v| v.is_finite());
        v.ok_or_else(|| format!("\"{field}\" is a number."))
    };
    let int = |low: i64, high: i64| {
        value
            .as_f64()
            .map(|v| v as i64)
            .filter(|v| (low..=high).contains(v))
            .ok_or_else(|| format!("\"{field}\" is a whole number from {low} to {high}."))
    };
    let flag = || {
        value
            .as_bool()
            .ok_or_else(|| format!("\"{field}\" is true or false."))
    };
    match f.kind {
        Kind::Float => put(script, at, &float(value)?.to_le_bytes()),
        Kind::Int => {
            let v = int(i32::MIN as i64, i32::MAX as i64)? as i32;
            put(script, at, &v.to_le_bytes());
        }
        Kind::Short => put(script, at, &(int(0, 0xFFFF)? as u16).to_le_bytes()),
        Kind::Object | Kind::Name => script[at] = int(0, 0xFF)? as u8,
        Kind::Vector => {
            let v = value.as_array().filter(|v| v.len() == 3);
            let v = v.ok_or_else(|| format!("\"{field}\" is three numbers."))?;
            let v = v.iter().map(float).collect::<Res<Vec<_>>>()?;
            for (k, v) in v.into_iter().enumerate() {
                put(script, at + k * 4, &v.to_le_bytes());
            }
        }
        Kind::Bit(mask) => {
            let old = u16(script, at)?;
            let new = if flag()? { old | mask } else { old & !mask };
            put(script, at, &new.to_le_bytes());
        }
        Kind::Flag => put(script, at, &(flag()? as u16).to_le_bytes()),
    }
    Ok(())
}

/// Sets one of an instruction's words, but not the first, which is its opcode and length.
pub fn set_word(script: &mut [u8], at: usize, word: usize, value: u32) -> Res<()> {
    let (_, length, _) = instruction(script, at)?;
    if word == 0 || word * 4 >= length {
        return Err(format!(
            "The instruction's arguments are its words 1 to {}.",
            (length / 4).saturating_sub(1)
        ));
    }
    put(script, at + word * 4, &value.to_le_bytes());
    Ok(())
}

/// Sets one argument in one of the package's effects.
pub fn set(p: &Package, effect: &str, at: usize, field: &str, value: &Value) -> Res<Changed> {
    let f = p.file(FILE)?;
    let mut z = f.zed()?.clone();
    let all = parse(&z)?;
    let e = find(&all, effect).ok_or_else(|| format!("The package has no effect {effect}."))?;
    let script = e.script.ok_or_else(|| format!("{effect} has no script."))?;
    set_field(&mut z.nodes[script].data, at, field, value)?;
    Ok(vec![(f.name.clone(), z.to_bytes())])
}

fn tracks(e: &Effect) -> Value {
    let instruction = |i: &Instruction| {
        let fields: Map<String, Value> = i
            .fields
            .iter()
            .map(|(f, a)| (f.name.to_owned(), a.json()))
            .collect();
        let words: Vec<String> = i.words.iter().map(|w| format!("{w:08x}")).collect();
        json!({
            "name": i.name(), "offset": i.at, "depth": i.depth, "condition": i.condition,
            "fields": fields, "words": words.join(" "),
        })
    };
    e.tracks
        .iter()
        .map(|t| {
            json!({
                "target": t.target,
                "instructions": t.instructions.iter().map(instruction).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// An effect with every instruction, for an AI.
pub fn json(p: &Package, e: &Effect) -> Value {
    let objects = e.objects.iter();
    let objects = objects.map(|(n, f, up)| json!({ "name": n, "flags": f, "parent": up }));
    json!({
        "name": e.name, "set": e.set, "names": e.names, "objects": objects.collect::<Vec<_>>(),
        "models": e.models(p), "spawns": e.starts(), "tracks": tracks(e),
    })
}

/// The effects by a part of their name, for an AI.
pub fn list_json(p: &Package, query: &str) -> Res<Value> {
    let query = query.to_lowercase();
    Ok(of(p)?
        .iter()
        .filter(|e| e.name.to_lowercase().contains(&query))
        .map(|e| {
            let mut ops: Vec<String> = e.instructions().map(Instruction::name).collect();
            ops.sort();
            ops.dedup();
            json!({
                "name": e.name, "set": e.set, "models": e.models(p), "spawns": e.starts(), "ops": ops,
                "tracks": e.tracks.iter().map(|t| &t.target).collect::<Vec<_>>(),
            })
        })
        .collect())
}

/// An effect with those it starts, and theirs.
pub fn tree(p: &Package, all: &[Effect], name: &str, depth: usize) -> Value {
    let Some(e) = find(all, name) else {
        return json!({ "name": name, "found": false });
    };
    let mut out = json(p, e);
    out["found"] = true.into();
    let textures = e.names.iter();
    let textures = textures.filter(|n| n.to_lowercase().ends_with(".tif"));
    out["textures"] = textures.collect::<Vec<_>>().into_iter().cloned().collect();
    if depth < 4 {
        let below = e.starts();
        out["spawns"] = below
            .into_iter()
            .map(|n| tree(p, all, n, depth + 1))
            .collect();
    }
    out
}

#[cfg(any(test, feature = "fixture"))]
pub mod sample {
    use super::*;

    fn op(op: u16, args: &[u32]) -> Vec<u8> {
        let len = (args.len() as u16 + 1) << 4;
        let mut d = [op.to_le_bytes(), len.to_le_bytes()].concat();
        d.extend(args.iter().flat_map(|a| a.to_le_bytes()));
        d
    }

    /// An effect that shows a cigarette or not, waits, lights, and starts another.
    pub fn file() -> Vec<u8> {
        let half = 0.5f32.to_bits();
        let mut body = Vec::new();
        // IF with one condition: its length covers the condition.
        body.extend([2, 0, 4 << 4, 0, 1, 0, 0, 0]);
        body.extend(op(0x0A, &[2f32.to_bits()]));
        body.extend(op(0x11, &[1 | 1 << 16]));
        body.extend(op(0x04, &[]));
        body.extend(op(0x11, &[1 << 16]));
        body.extend(op(0x05, &[]));
        body.extend(op(0x0F, &[8, half]));
        let mut light = [0; 15];
        light[0] = 0xF9 << 16;
        light[7..11].copy_from_slice(&[255f32, 128., 0., 20.].map(f32::to_bits));
        light[14] = half;
        body.extend(op(0x20, &light));
        body.extend(op(0x13, &[1 | 2 << 16, half, 0, 0]));
        body.extend(op(0x2D, &[0x200 | 0xF9 << 16 | 3 << 24]));
        let mut script = Vec::new();
        for w in [1, 0x102, 0, (TRACK + body.len()) as u32, 0, 0, 0] {
            script.extend(w.to_le_bytes());
        }
        script.extend(body);
        let mut z = Zed::default();
        z.push("Anim_Sets", vec![], 1);
        z.push("set", vec![], 2);
        z.push("Name_Table", vec![], 5);
        for n in ["NA", "show_cig", "cig", "crate", "smoke"] {
            z.push(n, vec![], 0);
        }
        z.push("Animation_List", vec![], 2);
        for (name, script) in [("show_cig", script), ("smoke", vec![])] {
            z.push(name, vec![], 4);
            z.push("Anim_Params", vec![0; 24], 0);
            z.push("Name_Index_Table", vec![0, 0, 1, 0, 2, 0, 4, 0, 3, 0], 0);
            let refs = [
                0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 4, 0, 1, 0, 0, 0, 0,
            ];
            z.push("Node_Ref_List", refs.to_vec(), 0);
            z.push("Seq_Data", script, 0);
        }
        z.root_value = 1;
        z.to_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_are_read_and_their_arguments_set() {
        let mut z = Zed::parse(&sample::file()).unwrap();
        let all = parse(&z).unwrap();
        assert_eq!(all.len(), 2);
        let e = &all[0];
        assert_eq!(e.tracks[0].target, "show_cig");
        let list = &e.tracks[0].instructions;
        let short: Vec<_> = list.iter().map(|i| (i.op, i.depth, i.condition)).collect();
        assert_eq!(
            short[..6],
            [
                (2, 0, false),
                (0x0A, 2, true),
                (0x11, 1, false),
                (4, 0, false),
                (0x11, 1, false),
                (5, 0, false)
            ]
        );
        assert_eq!(
            e.switches().collect::<Vec<_>>(),
            [("cig", true), ("cig", false)]
        );
        assert_eq!(e.starts(), ["smoke"]);
        assert_eq!(list[6].number("seconds"), Some(0.5));
        assert_eq!(list[7].vector("color"), Some([255., 128., 0.]));
        assert_eq!(list[8].text("object"), Some("crate"));

        let (wait, light, turn, call) = (list[6].at, list[7].at, list[8].at, list[9].at);
        let start = list[0].at;
        let d = &mut z.nodes[e.script.unwrap()].data;
        let old = d.clone();
        // Every argument written as it was leaves the script as it was.
        for i in list {
            for (f, a) in &i.fields {
                if !f.fixed && !matches!(a, Argument::Text(_)) {
                    set_field(d, i.at, f.name, &a.json()).unwrap();
                }
            }
        }
        assert_eq!(*d, old);
        set_field(d, wait, "seconds", &json!(1.25)).unwrap();
        set_field(d, light, "color", &json!([1, 2, 3])).unwrap();
        set_field(d, call, "waitForEnd", &json!(false)).unwrap();
        set_word(d, turn, 2, 7).unwrap();
        for (at, field, v) in [
            (start, "terms", json!(2)),
            (wait, "color", json!(1)),
            (wait, "seconds", json!("a")),
            (light, "color", json!([1])),
            (9999, "seconds", json!(1)),
        ] {
            assert!(set_field(d, at, field, &v).is_err());
        }
        assert!(set_word(d, wait, 0, 0).is_err() && set_word(d, wait, 3, 0).is_err());
        let list = parse(&z).unwrap().remove(0).tracks.remove(0).instructions;
        assert_eq!(list[6].number("seconds"), Some(1.25));
        assert_eq!(list[7].vector("color"), Some([1., 2., 3.]));
        assert!(!list[9].is("waitForEnd"));
        assert_eq!(list[8].words[2], 7);
    }

    #[test]
    fn damaged_scripts_are_read_as_far_as_they_go() {
        let z = Zed::parse(&sample::file()).unwrap();
        let script = parse(&z).unwrap()[0].script.unwrap();
        for at in 0..z.nodes[script].data.len() {
            let mut z = z.clone();
            z.nodes[script].data[at] = 0xFF;
            let _ = parse(&z);
            z.nodes[script].data.truncate(at);
            let _ = parse(&z);
        }
    }
}
