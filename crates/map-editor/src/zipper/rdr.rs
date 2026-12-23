//! `.rdr` tables: missions, characters, weapons, texts. A file is a pool of strings and a list of atoms of 8 bytes, a
//! type and a value; a list's value is where its items start. Many lists share one block of items, so a list is given
//! its own before one of them is changed. A table nothing changed is written as the bytes it was read from.

use std::collections::{HashMap, HashSet};

use serde_json::{Value as Json, json};

use crate::{
    Res,
    bytes::{align, latin1, put_u32, slice, u32},
};

const HEADER: usize = 12;
const MANY: usize = u16::MAX as usize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Type {
    Int,
    Float,
    Text,
    List,
    Other(u8),
}

impl Type {
    fn of(tag: u32) -> Self {
        match tag as u8 {
            1 => Type::Int,
            2 => Type::Float,
            3 => Type::Text,
            4 => Type::List,
            n => Type::Other(n),
        }
    }

    pub fn name(self) -> String {
        match self {
            Type::Int => "int".into(),
            Type::Float => "float".into(),
            Type::Text => "string".into(),
            Type::List => "list".into(),
            Type::Other(n) => format!("0x{n:02X}"),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Int(i32),
    Float(f32),
    Text(String),
}

impl Value {
    pub fn text(self) -> Option<String> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<f32> {
        match self {
            Value::Int(i) => Some(*i as f32),
            Value::Float(f) => Some(*f),
            Value::Text(_) => None,
        }
    }

    pub fn json(&self) -> Json {
        match self {
            Value::Int(i) => json!(i),
            Value::Float(f) => json!(f),
            Value::Text(t) => json!(t),
        }
    }
}

/// A step down a table: a field by its name, or an item by its place.
#[derive(Clone, PartialEq, Debug)]
pub enum Step {
    Field(String),
    Item(usize),
}

impl Step {
    pub fn path(list: &Json) -> Res<Vec<Step>> {
        let bad = "\"path\" is a list of field names and item numbers.";
        list.as_array()
            .ok_or(bad)?
            .iter()
            .map(|s| match s {
                Json::String(s) => Ok(Step::Field(s.clone())),
                _ => Ok(Step::Item(s.as_u64().ok_or(bad)? as usize)),
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Atom {
    tag: u32,
    value: u32,
}

const LIST: u32 = 4;

#[derive(Clone, Debug)]
pub struct Rdr {
    version: u32,
    pool: Vec<u8>,
    gap: Vec<u8>,
    tail: Vec<u8>,
    alignment: usize,
    atoms: Vec<Atom>,
}

pub fn is_plain(text: &str) -> bool {
    text.bytes().all(|b| (b' '..=b'~').contains(&b))
}

impl Default for Rdr {
    /// A table with an empty list for its root.
    fn default() -> Self {
        Self {
            version: 1,
            pool: Vec::new(),
            gap: Vec::new(),
            tail: Vec::new(),
            alignment: 4,
            atoms: vec![Atom {
                tag: LIST,
                value: 0,
            }],
        }
    }
}

impl Rdr {
    pub fn parse(d: &[u8]) -> Res<Self> {
        let pool = slice(d, HEADER, u32(d, 4)? as usize)?.to_vec();
        let (end, table) = (HEADER + pool.len(), u32(d, 8)? as usize);
        let gap = d
            .get(end..table)
            .ok_or("The table's parts run past the end of the file.")?
            .to_vec();
        let (atoms, tail) = d[table..].as_chunks::<8>();
        Ok(Self {
            version: u32(d, 0)?,
            pool,
            gap,
            tail: tail.to_vec(),
            // What the atoms' place honours, to keep when the pool grows.
            alignment: [64, 32, 16, 8, 4, 2, 1]
                .into_iter()
                .find(|a| align(end, *a) == table)
                .unwrap_or(4),
            atoms: atoms
                .iter()
                .map(|a| {
                    Ok(Atom {
                        tag: u32(a, 0)?,
                        value: u32(a, 4)?,
                    })
                })
                .collect::<Res<_>>()?,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let table = HEADER + self.pool.len() + self.gap.len();
        let mut out = vec![0; HEADER];
        put_u32(&mut out, 0, self.version);
        put_u32(&mut out, 4, self.pool.len() as u32);
        put_u32(&mut out, 8, table as u32);
        out.extend(&self.pool);
        out.extend(&self.gap);
        for a in &self.atoms {
            out.extend(a.tag.to_le_bytes());
            out.extend(a.value.to_le_bytes());
        }
        out.extend(&self.tail);
        out
    }

    // -- reading

    pub fn len(&self) -> usize {
        self.atoms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.atoms.is_empty()
    }

    pub fn kind(&self, atom: usize) -> Type {
        self.atoms
            .get(atom)
            .map_or(Type::Other(0), |a| Type::of(a.tag))
    }

    pub fn is_list(&self, atom: usize) -> bool {
        self.kind(atom) == Type::List
    }

    /// How many items a list says it has.
    pub fn count(&self, atom: usize) -> usize {
        self.atoms.get(atom).map_or(0, |a| (a.tag >> 16) as usize)
    }

    fn first(&self, list: usize) -> usize {
        self.atoms[list].value as usize / 8
    }

    fn string(&self, offset: u32) -> String {
        self.pool
            .get(offset as usize..)
            .map(latin1)
            .unwrap_or_default()
    }

    /// None for a list.
    pub fn value(&self, atom: usize) -> Option<Value> {
        let v = self.atoms.get(atom)?.value;
        match self.kind(atom) {
            Type::Int => Some(Value::Int(v as i32)),
            Type::Float => Some(Value::Float(f32::from_bits(v))),
            Type::Text => Some(Value::Text(self.string(v))),
            _ => None,
        }
    }

    pub fn text(&self, atom: usize) -> Option<String> {
        self.value(atom)?.text()
    }

    pub fn children(&self, list: usize) -> std::ops::Range<usize> {
        if !self.is_list(list) {
            return 0..0;
        }
        let first = self.first(list).min(self.atoms.len());
        first..(first + self.count(list)).min(self.atoms.len())
    }

    pub fn is_text(&self, atom: usize, text: &str) -> bool {
        self.kind(atom) == Type::Text && self.text(atom).as_deref() == Some(text)
    }

    /// The value of a field of a list: of an item that is a pair `[key, value]`, or the item after the key. A list
    /// that holds only another list, as most roots do, is looked through.
    pub fn field(&self, list: usize, key: &str) -> Option<usize> {
        self.find_field(list, key, 0)
    }

    fn find_field(&self, list: usize, key: &str, depth: usize) -> Option<usize> {
        let items = self.children(list);
        let pair = items.clone().find_map(|i| {
            let pair = self.children(i);
            (self.count(i) == 2 && pair.len() == 2 && self.is_text(pair.start, key))
                .then_some(pair.start + 1)
        });
        pair.or_else(|| {
            items
                .clone()
                .zip(items.clone().skip(1))
                .find(|(k, _)| self.is_text(*k, key))
                .map(|(_, v)| v)
        })
        .or_else(|| {
            (items.len() == 1 && self.is_list(items.start) && depth < 16)
                .then(|| self.find_field(items.start, key, depth + 1))?
        })
    }

    /// The values of a list; none for a list in it.
    pub fn values(&self, list: usize) -> Vec<Option<Value>> {
        self.children(list).map(|a| self.value(a)).collect()
    }

    /// The first value of a field, which is a list of values.
    pub fn first_of(&self, list: usize, key: &str) -> Option<Value> {
        let v = self.field(list, key)?;
        self.value(self.children(v).next()?)
    }

    pub fn text_of(&self, list: usize, key: &str) -> Option<String> {
        self.first_of(list, key)?.text()
    }

    pub fn number_of(&self, list: usize, key: &str) -> Option<f32> {
        self.first_of(list, key)?.number()
    }

    /// A field's numbers, when it has nothing else.
    pub fn numbers_of(&self, list: usize, key: &str) -> Option<Vec<f32>> {
        self.values(self.field(list, key)?)
            .into_iter()
            .map(|v| v?.number())
            .collect()
    }

    pub fn texts_of(&self, list: usize, key: &str) -> Vec<String> {
        self.field(list, key)
            .map(|f| self.values(f))
            .into_iter()
            .flatten()
            .filter_map(|v| v?.text())
            .collect()
    }

    /// The fields of a list in either form, each its name and its value's atom.
    pub fn fields(&self, list: usize) -> Vec<(String, usize)> {
        let items = self.children(list);
        if items.len() == 1
            && list != items.start
            && self.is_list(items.start)
            && self.count(items.start) != 2
        {
            return self.fields(items.start);
        }
        let (mut out, mut i) = (Vec::new(), items.start);
        while i < items.end {
            if self.kind(i) == Type::Text && i + 1 < items.end {
                out.push((self.text(i).unwrap_or_default(), i + 1));
                i += 1;
            } else if self.is_list(i) && self.count(i) == 2 {
                let pair = self.children(i);
                if pair.len() == 2
                    && let Some(key) = self.text(pair.start)
                {
                    out.push((key, pair.start + 1));
                }
            }
            i += 1;
        }
        out
    }

    /// The whole table as `[atom, type, value or count, items]`. A list shown before is only `"shared"` again.
    pub fn tree(&self) -> Json {
        fn node(r: &Rdr, a: usize, seen: &mut HashSet<usize>) -> Json {
            match r.kind(a) {
                Type::List if !seen.insert(a) => json!([a, "shared", r.count(a)]),
                Type::List => {
                    let items: Vec<Json> = r.children(a).map(|c| node(r, c, seen)).collect();
                    json!([a, "list", r.count(a), items])
                }
                t => {
                    let v = r
                        .value(a)
                        .map_or_else(|| json!(r.atoms[a].value), |v| v.json());
                    json!([a, t.name(), v])
                }
            }
        }
        if self.is_empty() {
            return json!([0, "list", 0, []]);
        }
        node(self, 0, &mut HashSet::new())
    }

    fn parent(&self, atom: usize) -> Option<usize> {
        (0..self.atoms.len()).find(|&i| {
            i != atom
                && self.is_list(i)
                && (self.first(i)..self.first(i) + self.count(i)).contains(&atom)
        })
    }

    // -- editing

    /// Gives a list its own copy of its items (not of what they hold); the first of them.
    pub fn own(&mut self, list: usize) -> Res<usize> {
        if !self.is_list(list) {
            return Err(format!("Atom {list} is not a list."));
        }
        let items = self.atoms[self.children(list)].to_vec();
        self.point(list, items)
    }

    /// As [`Self::own`], with a copy of everything under them.
    pub fn own_all(&mut self, list: usize) -> Res<usize> {
        if !self.is_list(list) {
            return Err(format!("Atom {list} is not a list."));
        }
        let copy = self.copy(list, 0)?;
        self.atoms[list] = copy;
        Ok(self.first(list))
    }

    fn copy(&mut self, atom: usize, depth: usize) -> Res<Atom> {
        if depth > 64 {
            return Err("The table's lists hold one another.".into());
        }
        let a = self.atoms[atom];
        if !self.is_list(atom) {
            return Ok(a);
        }
        let items = self.children(atom);
        let block = self.atoms.len();
        self.atoms
            .extend(std::iter::repeat_n(Atom { tag: 0, value: 0 }, items.len()));
        for (i, item) in items.enumerate() {
            self.atoms[block + i] = self.copy(item, depth + 1)?;
        }
        Ok(Atom {
            tag: a.tag,
            value: (block * 8) as u32,
        })
    }

    /// Puts items at the end of the table and points a list at them.
    fn point(&mut self, list: usize, items: Vec<Atom>) -> Res<usize> {
        if items.len() > MANY {
            return Err("The list is full.".into());
        }
        let first = self.atoms.len();
        self.atoms[list] = Atom {
            tag: self.atoms[list].tag & 0xFFFF | (items.len() as u32) << 16,
            value: (first * 8) as u32,
        };
        self.atoms.extend(items);
        Ok(first)
    }

    fn own_field(&mut self, list: usize, key: &str, depth: usize) -> Res<Option<usize>> {
        if !self.is_list(list) || depth > 16 {
            return Ok(None);
        }
        self.own(list)?;
        let items = self.children(list);
        for i in items.clone() {
            let pair = self.children(i);
            if self.count(i) == 2 && pair.len() == 2 && self.is_text(pair.start, key) {
                return Ok(Some(self.own(i)? + 1));
            }
        }
        for i in items.start..items.end.saturating_sub(1) {
            if self.is_text(i, key) {
                return Ok(Some(i + 1));
            }
        }
        if items.len() == 1 && self.is_list(items.start) {
            return self.own_field(items.start, key, depth + 1);
        }
        Ok(None)
    }

    /// Follows a path from the root.
    pub fn resolve(&self, path: &[Step]) -> Res<usize> {
        path.iter().try_fold(0, |at, step| {
            match step {
                Step::Field(key) => self.field(at, key),
                Step::Item(n) => self.children(at).nth(*n),
            }
            .ok_or_else(|| missing(step))
        })
    }

    /// Sets the values of the list a path leads to, each keeping its type. What else shares them stays.
    pub fn set_values(&mut self, path: &[Step], texts: &[String]) -> Res<()> {
        let mut at = 0;
        for step in path {
            at = match step {
                Step::Field(key) => self.own_field(at, key, 0)?,
                Step::Item(n) => {
                    self.own(at)?;
                    self.children(at).nth(*n)
                }
            }
            .ok_or_else(|| missing(step))?;
        }
        if !self.is_list(at) {
            return Err("The path does not lead to a list of values.".into());
        }
        if self.count(at) != texts.len() {
            return Err(format!(
                "The field has {} values, not {}.",
                self.count(at),
                texts.len()
            ));
        }
        let first = self.own(at)?;
        for (i, t) in texts.iter().enumerate() {
            self.set_text(first + i, t)?;
        }
        Ok(())
    }

    fn set(&mut self, atom: usize, kind: Type, value: u32) -> Res<()> {
        if self.kind(atom) != kind {
            return Err(format!("Atom {atom} is not of type {}.", kind.name()));
        }
        self.atoms[atom].value = value;
        Ok(())
    }

    pub fn set_int(&mut self, atom: usize, v: i32) -> Res<()> {
        self.set(atom, Type::Int, v as u32)
    }

    /// Sets a string, sharing one the pool has.
    pub fn set_string(&mut self, atom: usize, text: &str) -> Res<()> {
        if !is_plain(text) {
            return Err("Text here is plain characters: no accents or other scripts.".into());
        }
        let at = self.pooled(text);
        self.set(atom, Type::Text, at)
    }

    /// Sets a value from text, read as what the atom is.
    pub fn set_text(&mut self, atom: usize, text: &str) -> Res<()> {
        match self.kind(atom) {
            Type::Int => {
                let v = text
                    .trim()
                    .parse()
                    .map_err(|_| format!("\"{text}\" is not a whole number."))?;
                self.set_int(atom, v)
            }
            Type::Float => {
                let v: f32 = text
                    .trim()
                    .parse()
                    .ok()
                    .filter(|v: &f32| v.is_finite())
                    .ok_or_else(|| format!("\"{text}\" is not a number."))?;
                self.set(atom, Type::Float, v.to_bits())
            }
            Type::Text => self.set_string(atom, text),
            _ => Err("Only numbers and text have a value to set.".into()),
        }
    }

    pub fn append_list(&mut self, list: usize) -> Res<usize> {
        let mut items = self.atoms[self.children(list)].to_vec();
        items.push(Atom {
            tag: LIST,
            value: 0,
        });
        let count = items.len();
        Ok(self.point(list, items)? + count - 1)
    }

    pub fn remove_child(&mut self, list: usize, place: usize) -> Res<()> {
        let mut items = self.atoms[self.children(list)].to_vec();
        if place >= items.len() {
            return Err(format!("There is no item {place}."));
        }
        items.remove(place);
        self.point(list, items).map(|_| ())
    }

    /// Makes a list a run of keys, each followed by the list of its values.
    pub fn write_fields(&mut self, list: usize, fields: &[(String, Vec<Value>)]) -> Res<()> {
        let mut items = Vec::new();
        for (key, _) in fields {
            items.push(Atom {
                tag: 3,
                value: self.pooled(key),
            });
            items.push(Atom {
                tag: LIST,
                value: 0,
            });
        }
        let first = self.point(list, items)?;
        for (i, (key, values)) in fields.iter().enumerate() {
            let values = values
                .iter()
                .map(|v| {
                    Ok(match v {
                        Value::Int(v) => Atom {
                            tag: 1,
                            value: *v as u32,
                        },
                        Value::Float(v) => Atom {
                            tag: 2,
                            value: v.to_bits(),
                        },
                        Value::Text(t) if is_plain(t) => Atom {
                            tag: 3,
                            value: self.pooled(t),
                        },
                        Value::Text(_) => return Err(format!("{key} is not plain text.")),
                    })
                })
                .collect::<Res<_>>()?;
            self.point(first + i * 2 + 1, values)?;
        }
        Ok(())
    }

    /// Copies an item, with all under it, to after its list's last; the copy. What comes after moves along.
    pub fn duplicate(&mut self, item: usize) -> Res<usize> {
        let list = self
            .parent(item)
            .ok_or("Only an item of a list can be copied.")?;
        if self.count(list) >= MANY {
            return Err("The list is full.".into());
        }
        let mut copy = self.copy(item, 0)?;
        let at = self.first(list) + self.count(list);
        for i in 0..self.atoms.len() {
            if self.is_list(i) && self.first(i) >= at && self.count(i) > 0 {
                self.atoms[i].value += 8;
            }
        }
        if Type::of(copy.tag) == Type::List && copy.value as usize / 8 >= at {
            copy.value += 8;
        }
        self.atoms.insert(at, copy);
        let list = if list >= at { list + 1 } else { list };
        self.atoms[list].tag += 1 << 16;
        Ok(at)
    }

    /// Takes an item out of its list; what it held stays in the file, unused.
    pub fn remove(&mut self, item: usize) -> Res<()> {
        let list = self
            .parent(item)
            .ok_or("Only an item of a list can be removed.")?;
        self.atoms.remove(item);
        for i in 0..self.atoms.len() {
            if self.is_list(i) && self.first(i) > item {
                self.atoms[i].value -= 8;
            }
        }
        self.atoms[if list > item { list - 1 } else { list }].tag -= 1 << 16;
        Ok(())
    }

    /// Where the pool has a string, which is added when it does not.
    fn pooled(&mut self, text: &str) -> u32 {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        let found = (0..self.pool.len())
            .find(|&i| (i == 0 || self.pool[i - 1] == 0) && self.pool[i..].starts_with(&bytes));
        found.unwrap_or_else(|| {
            let at = self.pool.len();
            self.pool.extend(bytes);
            let end = HEADER + self.pool.len();
            self.gap = vec![0; align(end, self.alignment) - end];
            at
        }) as u32
    }
}

fn missing(step: &Step) -> String {
    match step {
        Step::Field(key) => format!("The table has no field \"{key}\" there."),
        Step::Item(n) => format!("The list has no item {n}."),
    }
}

// -- texts

/// The messages of a language table: each its key and the list that holds its text.
pub fn messages(r: &Rdr) -> Vec<(String, usize)> {
    let list = |record: usize, name: &str| {
        let items = r.children(record);
        items
            .clone()
            .zip(items.skip(1))
            .find(|(k, v)| r.is_text(*k, name) && r.is_list(*v))
            .map(|(_, v)| v)
    };
    (0..r.len())
        .filter(|a| r.is_list(*a))
        .filter_map(|a| {
            let key = r.text(r.children(list(a, "MSG_ID")?).next()?)?;
            Some((key, list(a, "LOCALIZED")?))
        })
        .collect()
}

pub fn message(r: &Rdr, list: usize) -> Option<String> {
    r.text(r.children(list).next()?)
}

/// Sets a message's text wherever the table has it; whether it does.
pub fn set_message(r: &mut Rdr, key: &str, text: &str) -> Res<bool> {
    let found: Vec<usize> = messages(r)
        .into_iter()
        .filter(|(k, _)| k == key)
        .map(|(_, l)| l)
        .collect();
    for list in &found {
        let first = r.own_all(*list)?;
        r.set_string(first, text)?;
    }
    Ok(!found.is_empty())
}

// -- characters

/// A thing worn: a model on a bone.
#[derive(Clone, Debug)]
pub struct Gear {
    pub name: String,
    pub model: String,
    pub bone: String,
    pub position: [f32; 3],
    /// In degrees.
    pub rotation: [f32; 3],
}

impl Gear {
    /// Eyes stand off the face where the table puts them, so heads are drawn without.
    pub fn is_eye(&self) -> bool {
        [&self.model, &self.name].iter().any(|n| {
            let n = n.to_lowercase();
            ["left_eye", "right_eye"].iter().any(|e| {
                n.find(e)
                    .is_some_and(|at| at == 0 || n.as_bytes()[at - 1] == b'_')
            })
        })
    }
}

#[derive(Clone, Debug)]
pub struct Carried {
    pub name: String,
    pub ammo: Option<i32>,
    pub magazines: Option<i32>,
}

/// A kind of character. What it leaves out is as its parent has it.
#[derive(Clone, Default, Debug)]
pub struct Character {
    pub name: String,
    /// Itself and those it takes after, the nearest first.
    pub chain: Vec<String>,
    /// Without the ending its file had; the game draws `MESH_<model>`.
    pub model: Option<String>,
    pub textures: Option<String>,
    pub animations: Option<String>,
    pub weapons: Option<Vec<Carried>>,
    pub gear: Option<Vec<String>>,
}

/// The kinds of character and what they can wear (`character.rdr`).
#[derive(Default, Debug)]
pub struct Characters {
    kinds: HashMap<String, (Option<String>, Character)>,
    pub gear: Vec<Gear>,
}

fn stem(file: &str) -> String {
    match file.rfind('.') {
        Some(at) if at > 0 => file[..at].to_owned(),
        _ => file.to_owned(),
    }
}

impl Characters {
    pub fn parse(d: &[u8]) -> Res<Self> {
        let r = Rdr::parse(d)?;
        let mut out = Self::default();
        let units = r.text_of(0, "AngleUnits").unwrap_or_default();
        let turn = if units.to_uppercase().starts_with("RAD") {
            180. / std::f32::consts::PI
        } else {
            1.
        };
        for row in r
            .field(0, "gear")
            .map(|g| r.children(g))
            .unwrap_or_default()
        {
            let (Some(name), Some(model)) = (r.text_of(row, "name"), r.text_of(row, "model"))
            else {
                continue;
            };
            let place: Vec<usize> = r
                .field(row, "ofs")
                .map_or(vec![], |o| r.children(o).collect());
            let vector = |i: usize| {
                let v = place.get(i).map(|a| r.values(*a)).unwrap_or_default();
                [0, 1, 2].map(|k| {
                    v.get(k)
                        .and_then(|v| v.as_ref()?.number())
                        .unwrap_or_default()
                })
            };
            out.gear.retain(|g| !g.name.eq_ignore_ascii_case(&name));
            out.gear.push(Gear {
                name,
                model: stem(&model),
                bone: place
                    .first()
                    .and_then(|a| r.text(*a))
                    .unwrap_or_else(|| "hips".into()),
                position: vector(1),
                rotation: vector(2).map(|v| v * turn),
            });
        }
        let Some(list) = r.field(0, "characters") else {
            return Ok(out);
        };
        let items: Vec<usize> = r.children(list).collect();
        let mut i = 0;
        while i < items.len() {
            let Some(name) = r.text(items[i]) else {
                i += 1;
                continue;
            };
            i += 1;
            let mut parent = None;
            if i + 1 < items.len() && r.is_text(items[i], ":") {
                parent = r.text(items[i + 1]);
                i += 2;
            }
            let mut c = Character {
                name: name.clone(),
                ..Character::default()
            };
            if let Some(&own) = items.get(i).filter(|a| r.is_list(**a)) {
                i += 1;
                c.model = r.text_of(own, "model_name").map(|m| stem(&m));
                c.textures = r.text_of(own, "texture_asset");
                c.animations = r.text_of(own, "anim_set");
                c.weapons = r.field(own, "default_weapons").map(|w| carried(&r, w));
                c.gear = r
                    .field(own, "default_gear")
                    .map(|_| r.texts_of(own, "default_gear"));
            }
            out.kinds.insert(name.to_lowercase(), (parent, c));
        }
        Ok(out)
    }

    /// A kind with what it takes from its parents; none when the table does not have it.
    pub fn get(&self, kind: &str) -> Option<Character> {
        let (mut parent, mut out) = self.kinds.get(&kind.to_lowercase())?.clone();
        out.chain.push(out.name.clone());
        while let Some((next, c)) = parent.and_then(|p| self.kinds.get(&p.to_lowercase())) {
            if out.chain.contains(&c.name) {
                break;
            }
            out.chain.push(c.name.clone());
            out.model = out.model.or_else(|| c.model.clone());
            out.textures = out.textures.or_else(|| c.textures.clone());
            out.animations = out.animations.or_else(|| c.animations.clone());
            out.weapons = out.weapons.or_else(|| c.weapons.clone());
            out.gear = out.gear.or_else(|| c.gear.clone());
            parent = next.clone();
        }
        Some(out)
    }

    pub fn all(&self) -> impl Iterator<Item = Character> {
        self.kinds.keys().filter_map(|k| self.get(k))
    }

    pub fn gear(&self, name: &str) -> Option<&Gear> {
        self.gear.iter().find(|g| g.name.eq_ignore_ascii_case(name))
    }
}

/// The weapons of a list, or the one that is the list.
fn carried(r: &Rdr, list: usize) -> Vec<Carried> {
    let one = |row: usize| {
        let whole = |key| match r.first_of(row, key) {
            Some(Value::Int(v)) => Some(v),
            _ => None,
        };
        Some(Carried {
            name: r.text_of(row, "wep_name").filter(|n| !n.is_empty())?,
            ammo: whole("ammo_count"),
            magazines: whole("mag_count"),
        })
    };
    let items = r.children(list);
    if items.len() == 2 && r.is_text(items.start, "wep_name") {
        return one(list).into_iter().collect();
    }
    items.filter(|i| r.is_list(*i)).filter_map(one).collect()
}

/// The clips each set of animations plays (`animset.rdr`), its own or those of the sets it includes.
#[derive(Default, Debug)]
pub struct AnimSets(HashMap<String, (Vec<String>, HashMap<String, String>)>);

impl AnimSets {
    pub fn parse(d: &[u8]) -> Res<Self> {
        fn visit(r: &Rdr, list: usize, depth: usize, out: &mut AnimSets) {
            if depth > 4 {
                return;
            }
            let Some(name) = r.text_of(list, "anim_set_name") else {
                for c in r.children(list) {
                    visit(r, c, depth + 1, out);
                }
                return;
            };
            let mut clips = HashMap::new();
            let list_of = r.field(list, "anim_set_anims");
            for a in list_of.map(|l| r.children(l)).unwrap_or_default() {
                let Some(kind) = r.text_of(a, "type_name") else {
                    continue;
                };
                let clip = r.text_of(a, "anim_name").or_else(|| {
                    r.children(r.field(a, "modes")?).find_map(|m| {
                        let v = r.values(m);
                        match v.as_slice() {
                            [Some(Value::Text(k)), Some(Value::Text(c)), ..] if k == "default" => {
                                Some(c.clone())
                            }
                            _ => None,
                        }
                    })
                });
                if let Some(clip) = clip {
                    clips.entry(kind.to_lowercase()).or_insert(clip);
                }
            }
            out.0
                .insert(name.to_lowercase(), (r.texts_of(list, "include"), clips));
        }
        let mut out = Self::default();
        visit(&Rdr::parse(d)?, 0, 0, &mut out);
        Ok(out)
    }

    pub fn clip(&self, set: &str, kind: &str) -> Option<String> {
        fn find<'a>(
            all: &'a AnimSets,
            set: &str,
            kind: &str,
            seen: &mut HashSet<String>,
        ) -> Option<&'a String> {
            let set = set.to_lowercase();
            let (includes, clips) = all.0.get(&set)?;
            if !seen.insert(set) {
                return None;
            }
            clips
                .get(kind)
                .or_else(|| includes.iter().find_map(|i| find(all, i, kind, seen)))
        }
        find(self, set, &kind.to_lowercase(), &mut HashSet::new()).cloned()
    }
}

/// How the game plays a clip (`motion.rdr`).
#[derive(Clone, Default, Debug)]
pub struct Motion {
    pub name: String,
    pub flags: Vec<String>,
    pub values: Vec<(String, f32)>,
    /// Effects it starts: each its name and when, in seconds.
    pub callbacks: Vec<(String, f32)>,
}

pub fn motions(d: &[u8]) -> Res<Vec<Motion>> {
    let r = Rdr::parse(d)?;
    let Some(list) = r.field(0, "animations") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for row in r.children(list) {
        let mut m = Motion::default();
        let items: Vec<usize> = r.children(row).collect();
        let mut i = 0;
        while i + 1 < items.len() {
            let (Some(key), v) = (r.text(items[i]), items[i + 1]) else {
                i += 1;
                continue;
            };
            if !r.is_list(v) {
                i += 1;
                continue;
            }
            i += 2;
            let one = |key: &str| {
                let f = r.field(v, key)?;
                r.value(if r.is_list(f) {
                    r.children(f).next()?
                } else {
                    f
                })
            };
            match key.as_str() {
                "anim_name" => m.name = message(&r, v).unwrap_or_default(),
                "zanim_callback" => {
                    if let Some(effect) = one("name").and_then(Value::text) {
                        let time = one("time").and_then(|t| t.number()).unwrap_or(0.);
                        m.callbacks.push((effect, time));
                    }
                }
                _ if r.count(v) == 0 => m.flags.push(key),
                _ => {
                    if let [Some(n)] = r.values(v).as_slice()
                        && let Some(n) = n.number()
                    {
                        m.values.push((key, n));
                    }
                }
            }
        }
        m.callbacks.sort_by(|a, b| a.1.total_cmp(&b.1));
        if !m.name.is_empty() {
            out.push(m);
        }
    }
    Ok(out)
}

// -- weapons

#[derive(Clone, Default, Debug)]
pub struct Weapon {
    pub name: String,
    pub model: String,
    pub fire: String,
    /// Every field with one value.
    pub fields: Vec<(String, Value)>,
}

/// The weapons of `zweapon.rdr`: its lists of keys and values that have a `ModelName`.
pub fn weapons(d: &[u8]) -> Res<Vec<Weapon>> {
    fn unwrap(r: &Rdr, mut a: usize) -> usize {
        for _ in 0..16 {
            if !r.is_list(a) || r.count(a) != 1 {
                break;
            }
            match r.children(a).next() {
                Some(c) => a = c,
                None => break,
            }
        }
        a
    }
    fn visit(r: &Rdr, list: usize, depth: usize, out: &mut Vec<Weapon>) {
        if depth > 8 {
            return;
        }
        let items: Vec<usize> = r.children(list).map(|c| unwrap(r, c)).collect();
        let (mut w, mut i) = (Weapon::default(), 0);
        // A note left between two fields is stepped over: the next text is a key again.
        while items.len() >= 4 && i + 1 < items.len() {
            if let Some(key) = r.text(items[i]) {
                if let Some(v) = r.value(items[i + 1]) {
                    match (key.to_lowercase().as_str(), &v) {
                        ("internalname", Value::Text(t)) => w.name.clone_from(t),
                        ("modelname", Value::Text(t)) => w.model.clone_from(t),
                        ("fireanimname", Value::Text(t)) => w.fire.clone_from(t),
                        _ => {}
                    }
                    w.fields.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
                    w.fields.push((key, v));
                }
                i += 1;
            }
            i += 1;
        }
        if !w.model.is_empty() {
            return out.push(w);
        }
        for c in items {
            if r.is_list(c) {
                visit(r, c, depth + 1, out);
            }
        }
    }
    let r = Rdr::parse(d)?;
    let mut out = Vec::new();
    visit(&r, 0, 0, &mut out);
    Ok(out)
}

/// Tables made here, for tests.
#[cfg(any(test, feature = "fixture"))]
pub mod build {
    use super::{Atom, LIST, Rdr};
    use T::*;

    /// A value to build a table from.
    pub enum T {
        I(i32),
        F(f32),
        S(&'static str),
        L(Vec<T>),
    }

    pub fn build(root: Vec<T>) -> Rdr {
        fn fill(r: &mut Rdr, list: usize, items: Vec<T>) {
            let atoms = items
                .iter()
                .map(|i| match i {
                    I(v) => Atom {
                        tag: 1,
                        value: *v as u32,
                    },
                    F(v) => Atom {
                        tag: 2,
                        value: v.to_bits(),
                    },
                    S(t) => Atom {
                        tag: 3,
                        value: r.pooled(t),
                    },
                    L(_) => Atom {
                        tag: LIST,
                        value: 0,
                    },
                })
                .collect();
            let first = r.point(list, atoms).unwrap();
            for (i, item) in items.into_iter().enumerate() {
                if let L(inner) = item {
                    fill(r, first + i, inner);
                }
            }
        }
        let mut r = Rdr::default();
        fill(&mut r, 0, root);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::build::{
        T::{self, *},
        build,
    };

    fn field(name: &'static str, values: Vec<T>) -> T {
        L(vec![S(name), L(values)])
    }

    #[test]
    fn unchanged_is_the_same_bytes() {
        let mut d = build(vec![field("a", vec![I(1), F(2.5)])]).to_bytes();
        d.extend([1, 2, 3]);
        assert_eq!(Rdr::parse(&d).unwrap().to_bytes(), d);
        assert!(Rdr::parse(&d[..8]).is_err());
    }

    #[test]
    fn a_shared_value_changes_only_where_it_is_set() {
        let mut r = build(vec![
            L(vec![field("x", vec![I(1)])]),
            L(vec![field("x", vec![I(1)])]),
        ]);
        let rows = r.children(0);
        // The second row's items are the first's.
        r.atoms[rows.start + 1] = r.atoms[rows.start];
        let path = [Step::Item(1), Step::Field("x".into())];
        r.set_values(&path, &["7".into()]).unwrap();
        let r = Rdr::parse(&r.to_bytes()).unwrap();
        let rows = r.children(0);
        assert_eq!(r.first_of(rows.start, "x"), Some(Value::Int(1)));
        assert_eq!(r.first_of(rows.start + 1, "x"), Some(Value::Int(7)));
        let mut r2 = r.clone();
        assert!(r2.set_values(&path, &["7.5".into()]).is_err());
        assert!(r2.set_values(&path, &[]).is_err());
        assert!(r2.set_values(&[Step::Field("y".into())], &[]).is_err());
    }

    #[test]
    fn items_are_copied_and_removed() {
        let mut r = build(vec![L(vec![S("k"), L(vec![I(5)])]), S("end")]);
        let first = r.children(0).start;
        let copy = r.duplicate(first).unwrap();
        assert_eq!(r.children(0).len(), 3);
        assert_eq!(r.first_of(copy, "k"), Some(Value::Int(5)));
        r.remove(r.children(0).start).unwrap();
        let left: Vec<_> = r.children(0).collect();
        assert_eq!(r.text(left[0]).as_deref(), Some("end"));
        assert_eq!(r.first_of(left[1], "k"), Some(Value::Int(5)));
    }

    #[test]
    fn characters_take_after_their_parents() {
        let weapon = |n| L(vec![field("wep_name", vec![S(n)])]);
        let r = build(vec![field(
            "characters",
            vec![
                S("base"),
                L(vec![
                    field("default_weapons", vec![weapon("M4"), weapon("M9")]),
                    field("anim_set", vec![S("Seal")]),
                ]),
                S("scout"),
                S(":"),
                S("base"),
                L(vec![field("anim_set", vec![S("Guard")])]),
            ],
        )]);
        let l = Characters::parse(&r.to_bytes()).unwrap();
        let scout = l.get("Scout").unwrap();
        let names: Vec<_> = scout.weapons.unwrap().into_iter().map(|w| w.name).collect();
        assert_eq!(names, ["M4", "M9"]);
        assert_eq!(scout.animations.as_deref(), Some("Guard"));
        assert_eq!(scout.chain, ["scout", "base"]);
        assert!(l.get("nobody").is_none());
    }

    #[test]
    fn weapons_and_texts_are_read() {
        let r = build(vec![L(vec![
            S("ZWEAPON"),
            L(vec![L(vec![
                S("InternalName"),
                L(vec![S("9mm")]),
                I(40),
                S("ModelName"),
                L(vec![S("mp5")]),
                S("FireWait"),
                L(vec![F(0.1)]),
            ])]),
        ])]);
        let w = weapons(&r.to_bytes()).unwrap();
        assert_eq!((w[0].name.as_str(), w[0].model.as_str()), ("9mm", "mp5"));
        let mut r = build(vec![L(vec![
            S("MSG_ID"),
            L(vec![S("_A_")]),
            S("LOCALIZED"),
            L(vec![S("Old")]),
        ])]);
        assert!(set_message(&mut r, "_A_", "New").unwrap());
        assert!(!set_message(&mut r, "_B_", "New").unwrap());
        assert_eq!(message(&r, messages(&r)[0].1).as_deref(), Some("New"));
    }
}
