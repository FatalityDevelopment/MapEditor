//! Changes to one record of a file, however deep in archives in it: the archives around it are kept, every other byte
//! as it was. These are the edits of the Asset Viewer.

use serde_json::{Value, json};

use crate::{
    Res,
    bytes::{put, slice},
    matrix::inverse,
    media::{card, screen},
    ops::{index, numbers, text},
    picture::Picture,
    places::Kind,
    zipper::{
        edits::Changed,
        package::Package,
        points,
        rdr::Rdr,
        zed::{self, Tree, Zed},
    },
};

type Change<'a> = Box<dyn Fn(&[u8]) -> Res<Vec<u8>> + 'a>;

/// The way to a record, `"inner"` of an edit.
fn way(op: &Value) -> Res<Vec<usize>> {
    let read = || -> Option<Vec<usize>> {
        let all = op["inner"].as_array()?.iter();
        all.map(|v| v.as_u64().map(|v| v as usize)).collect()
    };
    match &op["inner"] {
        Value::Null => Ok(Vec::new()),
        _ => read().ok_or_else(|| "\"inner\" is a list of the places of records.".into()),
    }
}

fn node(d: &[u8], i: usize) -> Res<zed::Node> {
    let z = Zed::parse(d)?;
    z.nodes
        .into_iter()
        .nth(i)
        .ok_or_else(|| format!("There is no record {i}."))
}

/// Changes what is at the end of `way`, and each archive on it.
fn rebuild(d: &[u8], way: &[usize], change: &dyn Fn(&[u8]) -> Res<Vec<u8>>) -> Res<Vec<u8>> {
    match way.split_first() {
        None => change(d),
        Some((first, rest)) => {
            let inside = rebuild(&node(d, *first)?.data, rest, change)?;
            zed::splice(d, *first, &inside)
        }
    }
}

/// One of the edits of a record, or none when `op` is another edit.
pub fn make(p: &Package, op: &Value) -> Option<Res<(String, Changed, Value)>> {
    let kind = op["op"].as_str()?;
    let made = || -> Res<(String, Changed, Value)> {
        let file = p.file(text(op, "file")?)?;
        let way = way(op)?;
        let name = match way.split_last() {
            None => file.name.clone(),
            Some((last, before)) => {
                let mut d = file.data.to_vec();
                for i in before {
                    d = node(&d, *i)?.data;
                }
                node(&d, *last)?.name
            }
        };
        let answer = std::cell::RefCell::new(json!({}));
        let (label, change): (String, Change) = match kind {
            "editRecord" => {
                let edit = &op["edit"];
                let what = label(edit)?;
                let of = name.clone();
                let answer = &answer;
                let change = move |d: &[u8]| {
                    let (new, said) = apply(d, &of, edit)?;
                    *answer.borrow_mut() = said;
                    Ok(new)
                };
                (format!("{what} {name}"), Box::new(change))
            }
            "replaceRecord" => {
                let path = text(op, "path")?;
                let new = std::fs::read(path).map_err(|e| format!("{path} cannot be read: {e}"))?;
                (
                    format!("Replace {name}"),
                    Box::new(move |_| Ok(new.clone())),
                )
            }
            "addRecord" => {
                let path = text(op, "path")?;
                let new = std::fs::read(path).map_err(|e| format!("{path} cannot be read: {e}"))?;
                let named = std::path::Path::new(path).file_name().unwrap_or_default();
                let named = match op["name"].as_str() {
                    Some(n) => n.to_owned(),
                    None => named.to_string_lossy().into_owned(),
                };
                if named.is_empty() || !named.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                    return Err("A record's name is plain characters.".into());
                }
                let label = format!("Add {named} to {name}");
                let change = move |d: &[u8]| {
                    let mut z = Zed::parse(d)?;
                    if z.nodes.iter().any(|n| n.name.eq_ignore_ascii_case(&named)) {
                        return Err(format!("There is a record {named} already."));
                    }
                    z.add(&Tree {
                        name: named.clone(),
                        data: new.clone(),
                        children: Vec::new(),
                    });
                    Ok(z.to_bytes())
                };
                (label, Box::new(change))
            }
            _ => {
                let (last, before) = way
                    .split_last()
                    .ok_or("Only a record of an archive can be removed.")?;
                let new = rebuild(&file.data, before, &|d| {
                    let mut z = Zed::parse(d)?;
                    z.remove(*last);
                    Ok(z.to_bytes())
                })?;
                let label = format!("Remove {name}");
                return Ok((label, vec![(file.name.clone(), new)], json!({})));
            }
        };
        let new = rebuild(&file.data, &way, &change)?;
        drop(change);
        Ok((label, vec![(file.name.clone(), new)], answer.into_inner()))
    };
    ["editRecord", "replaceRecord", "addRecord", "removeRecord"]
        .contains(&kind)
        .then(made)
}

fn label(edit: &Value) -> Res<&'static str> {
    Ok(match text(edit, "kind")? {
        "tableSet" => "Set a value in",
        "tableDuplicate" => "Copy a list item in",
        "tableRemove" => "Remove a list item from",
        "aiMap" => "Change an AI map in",
        "text" => "Edit",
        "bytes" => "Patch bytes in",
        "picture" => "Replace the picture of",
        "saveTitle" => "Change the title of",
        "node" => "Change a scene node in",
        "modelName" => "Change a model reference in",
        k => return Err(format!("There is no edit of a record called {k}.")),
    })
}

fn apply(d: &[u8], name: &str, edit: &Value) -> Res<(Vec<u8>, Value)> {
    let only = |d: Vec<u8>| Ok((d, json!({})));
    let table = |change: &dyn Fn(&mut Rdr, usize) -> Res<Value>| -> Res<(Vec<u8>, Value)> {
        let mut r = Rdr::parse(d)?;
        let atom = index(edit, "atom")?;
        if atom >= r.len() {
            return Err(format!("The table has no value {atom}."));
        }
        let said = change(&mut r, atom)?;
        Ok((r.to_bytes(), said))
    };
    match text(edit, "kind")? {
        "tableSet" => table(&|r, atom| {
            let value = match &edit["value"] {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => return Err("\"value\" is a number or a text.".into()),
            };
            r.set_text(atom, &value)?;
            Ok(json!({}))
        }),
        "tableDuplicate" => table(&|r, atom| Ok(json!({ "atom": r.duplicate(atom)? }))),
        "tableRemove" => table(&|r, atom| {
            r.remove(atom)?;
            Ok(json!({}))
        }),
        "aiMap" => only(points::set_grid(
            d,
            index(edit, "map")?,
            edit["name"].as_str(),
            numbers(edit, "min")?,
            numbers(edit, "max")?,
            numbers(edit, "scale")?,
        )?),
        "text" => {
            let new = edit["text"].as_str().ok_or("This edit needs \"text\".")?;
            let plain = |b: u8| (0x20..0x7F).contains(&b) || b"\r\n\t".contains(&b);
            if !new.bytes().all(plain) {
                return Err(
                    "The discs' texts are plain characters: no accents or other scripts.".into(),
                );
            }
            only(new.into())
        }
        "bytes" => {
            let at = index(edit, "offset")?;
            let hex = text(edit, "hex")?;
            let digits: Option<Vec<u8>> = hex
                .chars()
                .filter(|c| !c.is_whitespace())
                .map(|c| c.to_digit(16).map(|d| d as u8))
                .collect();
            let new: Vec<u8> = digits
                .filter(|d| d.len().is_multiple_of(2) && !d.is_empty())
                .ok_or("\"hex\" is two digits for each byte.")?
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[a, b]| a << 4 | b)
                .collect();
            slice(d, at, new.len()).map_err(|_| format!("There are only {} bytes.", d.len()))?;
            let mut out = d.to_vec();
            put(&mut out, at, &new);
            only(out)
        }
        "picture" => {
            let picture = Picture::of(edit)?;
            only(match Kind::of(name, Some(&d[..d.len().min(512)])) {
                Kind::Icon => card::Icon::with_texture(d, &picture)?,
                Kind::Screen => {
                    let l = screen::layout(d).ok_or("No size of a screen fits this file.")?;
                    screen::write(d, &picture.resized(l.width, l.height))?
                }
                _ => return Err(format!("{name} is not a picture.")),
            })
        }
        "saveTitle" => {
            let mut t = card::Title::parse(d).ok_or("This is not a save's icon.sys.")?;
            for (to, key) in [(&mut t.lines[..], "lines"), (&mut t.icons[..], "icons")] {
                let Some(new) = edit[key].as_array() else {
                    continue;
                };
                for (to, new) in to.iter_mut().zip(new) {
                    *to = new.as_str().unwrap_or(to).to_owned();
                }
            }
            only(t.write(d)?)
        }
        "node" => {
            let i = index(edit, "record")?;
            let n = node(d, i)?;
            if n.name != "nparams" || n.data.len() < 64 {
                return Err(format!("Record {i} does not place a node."));
            }
            let whole = |key: &str| -> Res<Option<u32>> {
                match &edit[key] {
                    Value::Null => Ok(None),
                    v => v
                        .as_u64()
                        .and_then(|v| u32::try_from(v).ok())
                        .map(Some)
                        .ok_or_else(|| format!("\"{key}\" is a whole number, 0 or more.")),
                }
            };
            let matrix = numbers::<16>(edit, "matrix")?;
            if matrix.is_some_and(|m| inverse(&m).is_none()) {
                return Err("\"matrix\" flattens what it places.".into());
            }
            let (min, max) = (numbers::<3>(edit, "min")?, numbers::<3>(edit, "max")?);
            let mut words: Vec<(usize, u32)> = Vec::new();
            let mut floats = |at: usize, v: &[f32]| {
                words.extend(v.iter().enumerate().map(|(k, v)| (at + k * 4, v.to_bits())));
            };
            floats(0, matrix.as_ref().map_or(&[], |m| &m[..]));
            floats(64, min.as_ref().map_or(&[], |m| &m[..]));
            floats(76, max.as_ref().map_or(&[], |m| &m[..]));
            words.extend(whole("kindWord")?.map(|v| (88, v)));
            words.extend(whole("flags")?.map(|v| (92, v)));
            let mut out = n.data;
            // Some records stop before the words that are set.
            if words.iter().any(|w| w.0 + 4 > out.len()) {
                out.resize(96, 0);
            }
            for (at, v) in words {
                put(&mut out, at, &v.to_le_bytes());
            }
            only(zed::splice(d, i, &out)?)
        }
        _ => {
            let i = index(edit, "record")?;
            let n = node(d, i)?;
            let new = text(edit, "name")?;
            if n.name != "model_name" {
                return Err(format!("Record {i} does not name a model."));
            }
            if !new.bytes().all(|b| (0x20..0x7F).contains(&b)) {
                return Err("A model's name is plain characters.".into());
            }
            // One that fits keeps the record's size, so that nothing moves.
            let mut out = vec![0; n.data.len().max((new.len() + 1).next_multiple_of(4))];
            put(&mut out, 0, new.as_bytes());
            only(zed::splice(d, i, &out)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fixture::Folder,
        matrix::position_of,
        media,
        places::{self, Place, View},
        session::Session,
        zipper::rdr::build::{T::*, build},
    };

    fn archive(records: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut z = Zed::default();
        for (name, data) in records {
            z.push(name, data.clone(), 0);
        }
        z.to_bytes()
    }

    #[test]
    fn records_are_changed_where_they_are() {
        let dir = Folder::new("records");
        let table = build(vec![L(vec![S("rate"), I(3)]), L(vec![S("name"), S("a")])]).to_bytes();
        let inside = archive(&[("a.rdr", table), ("b.bin", vec![1, 2, 3, 4])]);
        let others = [
            ("note.txt", b"one line\r\n".to_vec()),
            ("in.zar", inside),
            ("icon.sys", media::card::sample::title()),
            ("s.ico", media::card::sample::icon(true)),
        ];
        std::fs::write(dir.0.join("A.ZAR"), archive(&others)).unwrap();
        std::fs::write(dir.0.join("M9_GEO.ZED"), crate::fixture::geo()).unwrap();
        let mut s = Session::open(&dir.0).unwrap();
        let place = |inner: &[usize]| Place {
            path: dir.0.join("A.ZAR"),
            inner: inner.to_vec(),
        };
        let look = |s: &Session, inner: &[usize]| {
            places::look(&place(inner), Some(&s.package)).unwrap().view
        };
        let mut edit = |inner: &[usize], edit: Value| {
            s.edit(&json!({ "op": "editRecord", "file": "A.ZAR", "inner": inner, "edit": edit }))
                .map(|v| (v, s.clone()))
        };

        let (said, now) = edit(&[1, 0], json!({ "kind": "tableDuplicate", "atom": 1 })).unwrap();
        let atom = said["atom"].as_u64().unwrap() as usize;
        assert_eq!(said["result"]["description"], "Copy a list item in a.rdr");
        let View::Table(r) = look(&now, &[1, 0]) else {
            panic!("a table");
        };
        assert_eq!((r.count(0), r.is_list(atom)), (3, true));
        let value = r.children(r.children(0).start).start + 1;
        let set = json!({ "kind": "tableSet", "atom": value, "value": "8" });
        let (_, now) = edit(&[1, 0], set).unwrap();
        let View::Table(r) = look(&now, &[1, 0]) else {
            panic!("a table");
        };
        assert_eq!(r.value(value), Some(crate::zipper::rdr::Value::Int(8)));
        edit(&[1, 0], json!({ "kind": "tableRemove", "atom": atom })).unwrap();
        let (_, now) = edit(
            &[1, 1],
            json!({ "kind": "bytes", "offset": 2, "hex": "ff 0A" }),
        )
        .unwrap();
        let View::Bytes(b, _) = look(&now, &[1, 1]) else {
            panic!("bytes");
        };
        assert_eq!(*b, [1, 2, 0xFF, 0x0A]);
        let (_, now) = edit(&[0], json!({ "kind": "text", "text": "two\r\nlines\r\n" })).unwrap();
        assert!(matches!(look(&now, &[0]), View::Text(t) if t == "two\r\nlines\r\n"));
        let title = json!({ "kind": "saveTitle", "lines": ["New", null], "icons": ["c.ico"] });
        let (_, now) = edit(&[2], title).unwrap();
        let View::Title(t) = look(&now, &[2]) else {
            panic!("a title");
        };
        assert_eq!(
            (t.lines, &*t.icons[0]),
            (["New".into(), "Save-1".into()], "c.ico")
        );
        let red = Picture::new(1, 1, vec![255, 0, 0, 255]).to_png().unwrap();
        std::fs::write(dir.0.join("red.png"), red).unwrap();
        let png = dir.0.join("red.png");
        let (_, now) = edit(&[3], json!({ "kind": "picture", "imagePath": png })).unwrap();
        let View::Icon(i) = look(&now, &[3]) else {
            panic!("an icon");
        };
        assert_eq!(
            i.texture.unwrap().rgba[128 * 128 * 4 - 4..],
            [255, 0, 0, 255]
        );
        for (inner, bad) in [
            (&[0][..], json!({ "kind": "text", "text": "é" })),
            (&[0], json!({ "kind": "picture", "imagePath": png })),
            (
                &[1, 1],
                json!({ "kind": "bytes", "offset": 3, "hex": "0102" }),
            ),
            (
                &[1, 1],
                json!({ "kind": "bytes", "offset": 0, "hex": "012" }),
            ),
            (
                &[1, 0],
                json!({ "kind": "tableSet", "atom": 9999, "value": 1 }),
            ),
            (&[9], json!({ "kind": "text", "text": "" })),
            (&[0], json!({ "kind": "other" })),
        ] {
            assert!(edit(inner, bad.clone()).is_err(), "{bad}");
        }

        // Whole records.
        let note = dir.0.join("new.txt");
        std::fs::write(&note, "new text").unwrap();
        let mut other = |op: &str, inner: &[usize]| {
            let op = json!({ "op": op, "file": "A.ZAR", "inner": inner, "path": note });
            s.edit(&op).map(|_| s.clone())
        };
        let now = other("replaceRecord", &[1, 1]).unwrap();
        assert!(matches!(look(&now, &[1, 1]), View::Text(t) if t == "new text"));
        let now = other("addRecord", &[1]).unwrap();
        assert_eq!(
            places::name(&place(&[1, 2]), Some(&now.package)).unwrap(),
            "new.txt"
        );
        assert!(other("addRecord", &[1]).is_err() && other("removeRecord", &[]).is_err());
        let now = other("removeRecord", &[1, 0]).unwrap();
        assert_eq!(
            places::name(&place(&[1, 0]), Some(&now.package)).unwrap(),
            "b.bin"
        );

        // A node of the scene.
        let look = |s: &Session| {
            let geo = &s.package.file("M9_GEO.ZED").unwrap().data;
            places::nodes(&Zed::parse(geo).unwrap())
        };
        let i = look(&s).iter().position(|n| n.reference.is_some()).unwrap();
        let n = look(&s).swap_remove(i);
        let mut m = crate::matrix::IDENTITY;
        m[12] = 5.;
        let node = json!({ "kind": "node", "record": n.params, "matrix": m, "max": [1, 2, 3], "flags": 7 });
        let named = json!({ "kind": "modelName", "record": n.reference.as_ref().unwrap().0, "name": "a_much_longer_name" });
        for edit in [node, named] {
            s.edit(&json!({ "op": "editRecord", "file": "M9_GEO.ZED", "edit": edit }))
                .unwrap();
        }
        let new = look(&s).swap_remove(i);
        assert_eq!(
            (position_of(&new.matrix), new.max, new.flags),
            ([5., 0., 0.], [1., 2., 3.], 7)
        );
        assert_eq!(
            (new.reference.unwrap().1.as_str(), new.min),
            ("a_much_longer_name", n.min)
        );
    }
}
