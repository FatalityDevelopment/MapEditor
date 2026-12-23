//! The files that place the map's things (`.IPL`): lists of text for each part of the map, and beside them, in the
//! archive, lists of numbers that are read as the player comes near. Things name their copy for far away by its row in
//! the part's list of text.

use std::sync::Arc;

use crate::{
    Res,
    bytes::{latin1_all, put_f32, put_u32, to_latin1},
    matrix::{Matrix, multiply},
    zipper::motion::{matrix, turn_of},
};

use super::files::{number, real, reals, word};

/// The game's Z goes up, and here Y does.
pub const UP: Matrix = [
    1., 0., 0., 0., 0., 0., -1., 0., 0., 1., 0., 0., 0., 0., 0., 1.,
];
/// Back to the game's.
pub const DOWN: Matrix = [
    1., 0., 0., 0., 0., 0., 1., 0., 0., -1., 0., 0., 0., 0., 0., 1.,
];
const RECORD: usize = 40;

#[derive(Clone, PartialEq, Debug)]
pub struct Row {
    /// The model's number, and its name when the file has it.
    pub id: i32,
    pub name: String,
    interior: i32,
    /// In the game's space.
    place: [f32; 3],
    turn: [f32; 4],
    /// The row of its copy for far away.
    pub far: Option<usize>,
}

impl Row {
    /// Not out of doors. 13 is everywhere.
    pub fn is_inside(&self) -> bool {
        !matches!(self.interior & 0xFF, 0 | 13)
    }

    pub fn matrix(&self) -> Matrix {
        // The file has the turn the other way round.
        let [x, y, z, w] = self.turn;
        let long = self.turn.iter().map(|v| v * v).sum::<f32>().sqrt();
        let turn = if long > 1e-6 && long.is_finite() {
            [-x / long, -y / long, -z / long, w / long]
        } else {
            [0., 0., 0., 1.]
        };
        multiply(&multiply(&UP, &matrix(self.place, turn)), &DOWN)
    }

    pub fn put(&mut self, m: &Matrix) {
        let g = multiply(&multiply(&DOWN, m), &UP);
        let [x, y, z, w] = turn_of(&g);
        self.place = [g[12], g[13], g[14]];
        self.turn = [-x, -y, -z, w];
    }

    /// Another thing at a place, of the same part of the map.
    pub fn another(&self, id: i32, name: &str, m: &Matrix) -> Self {
        let mut out = Self {
            id,
            name: name.to_owned(),
            far: None,
            ..self.clone()
        };
        out.put(m);
        out
    }

    /// Only keeps which rooms it is in, and not what else the number says of the thing it was copied from.
    pub fn keep_room(&mut self) {
        self.interior &= 0xFF;
    }

    fn cells(&self) -> [String; 11] {
        let number = |v: f32| {
            if v.abs() < 1e-6 {
                "0".into()
            } else {
                v.to_string()
            }
        };
        let [x, y, z] = self.place.map(number);
        let [a, b, c, d] = self.turn.map(number);
        let far = self.far.map_or_else(|| "-1".into(), |r| r.to_string());
        let (id, name) = (self.id.to_string(), self.name.clone());
        [
            id,
            name,
            self.interior.to_string(),
            x,
            y,
            z,
            a,
            b,
            c,
            d,
            far,
        ]
    }
}

/// One file of placed things.
#[derive(Clone)]
pub struct Placed {
    /// What edits call it.
    pub name: String,
    /// The part of the map it is of, and the folder that is in.
    pub zone: String,
    pub region: String,
    pub is_text: bool,
    pub data: Arc<[u8]>,
    /// A row the file has but that says nothing is none.
    pub rows: Vec<Option<Row>>,
}

fn text_row(line: &str) -> Option<Row> {
    let c: Vec<&str> = line.split(',').map(str::trim).collect();
    let real = |k: usize| c.get(k)?.parse::<f32>().ok().filter(|v| v.is_finite());
    let whole = |k: usize| c.get(k)?.parse::<i32>().ok();
    Some(Row {
        id: whole(0)?,
        name: (*c.get(1)?).to_owned(),
        interior: whole(2)?,
        place: [real(3)?, real(4)?, real(5)?],
        turn: [real(6)?, real(7)?, real(8)?, real(9)?],
        far: usize::try_from(whole(10)?).ok(),
    })
}

/// What a line of a list says without its comment.
fn said(line: &str) -> &str {
    line.split('#').next().unwrap_or_default().trim()
}

impl Placed {
    /// Reads the file's rows; none when it is not one.
    pub fn read(mut self) -> Option<Self> {
        self.rows = if self.is_text {
            let all = super::files::rows(&self.data).into_iter();
            all.filter(|r| r.0 == "inst")
                .map(|r| text_row(&r.1.join(",")))
                .collect()
        } else {
            let d = &self.data;
            let (count, start) = (word(d, 4) as usize, word(d, 28) as usize);
            let fits = start >= 76 && count.checked_mul(RECORD)?.checked_add(start)? <= d.len();
            if !d.starts_with(b"bnry") || !fits {
                return None;
            }
            let of = |i: usize| {
                let at = start + i * RECORD;
                let finite = (0..7).all(|k| real(d, at + 4 * k).is_finite());
                finite.then(|| Row {
                    place: reals(d, at),
                    turn: reals(d, at + 12),
                    id: number(d, at + 28),
                    name: String::new(),
                    interior: number(d, at + 32),
                    far: usize::try_from(number(d, at + 36)).ok(),
                })
            };
            (0..count).map(of).collect()
        };
        Some(self)
    }

    /// The file with other rows: those of its own at their old places, each as it was or changed or gone, and more
    /// after them. What did not change keeps its bytes.
    pub fn write(&self, own: &[Option<Row>], gone: &[usize], more: &[Row]) -> Res<Vec<u8>> {
        if self.is_text {
            return self.write_text(own, gone, more);
        }
        let d = &self.data;
        let (count, start) = (word(d, 4) as usize, word(d, 28) as usize);
        let end = start + count * RECORD;
        let mut out = d[..start].to_vec();
        let put = |at: Option<usize>, row: Option<&Row>| {
            let mut r = at.map_or(vec![0; RECORD], |at| d[at..at + RECORD].to_vec());
            if let Some(row) = row {
                let numbers = row.place.iter().chain(&row.turn);
                for (k, v) in numbers.enumerate() {
                    put_f32(&mut r, k * 4, *v);
                }
                let far = row.far.map_or(u32::MAX, |f| f as u32);
                for (k, v) in [(28, row.id as u32), (32, row.interior as u32), (36, far)] {
                    put_u32(&mut r, k, v);
                }
            }
            r
        };
        for (i, row) in own.iter().enumerate().filter(|r| !gone.contains(&r.0)) {
            let changed = row.as_ref().filter(|r| self.rows[i].as_ref() != Some(*r));
            out.extend(put(Some(start + i * RECORD), changed));
        }
        for row in more {
            out.extend(put(None, Some(row)));
        }
        let now = out.len();
        out.extend(&d[end..]);
        // The archive has it at whole sectors, with nothing at its end: it need not take another one.
        let has_room = out.len() < d.len() || out[d.len()..].iter().all(|b| *b == 0);
        if has_room {
            out.resize(d.len(), 0);
        }
        put_u32(&mut out, 4, ((now - start) / RECORD) as u32);
        // What is after the things moved along.
        for k in (36..=68).step_by(8) {
            let at = word(d, k) as usize;
            if at >= end {
                put_u32(&mut out, k, (at + now - end) as u32);
            }
        }
        Ok(out)
    }

    fn write_text(&self, own: &[Option<Row>], gone: &[usize], more: &[Row]) -> Res<Vec<u8>> {
        let text = latin1_all(&self.data);
        let ends = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let mut out = String::with_capacity(text.len());
        let mut section: Option<String> = None;
        let (mut at, mut left) = (0, more);
        for line in text.split_inclusive('\n') {
            let says = said(line);
            match &section {
                _ if says.is_empty() => {}
                None => section = Some(says.to_lowercase()),
                Some(s) if says.eq_ignore_ascii_case("end") => {
                    if s == "inst" {
                        for row in std::mem::take(&mut left) {
                            out += &row.cells().join(", ");
                            out += ends;
                        }
                    }
                    section = None;
                }
                Some(s) if s == "inst" => {
                    let i = at;
                    at += 1;
                    if gone.contains(&i) {
                        continue;
                    }
                    if let (Some(Some(new)), Some(Some(old))) = (own.get(i), self.rows.get(i))
                        && new != old
                    {
                        let mut cells: Vec<String> =
                            says.split(',').map(|c| c.trim().to_owned()).collect();
                        // Only what changed is written another way than it was.
                        for (k, (a, b)) in old.cells().into_iter().zip(new.cells()).enumerate() {
                            if a != b {
                                cells[k] = b;
                            }
                        }
                        out += &cells.join(", ");
                        if let Some(at) = line.find('#') {
                            out += " ";
                            out += &line[at..];
                        } else {
                            out += &line[line.trim_end().len()..];
                        }
                        continue;
                    }
                }
                Some(_) => {}
            }
            out += line;
        }
        if !left.is_empty() {
            return Err(format!("{} has no list of things to add to.", self.name));
        }
        Ok(to_latin1(&out))
    }
}
