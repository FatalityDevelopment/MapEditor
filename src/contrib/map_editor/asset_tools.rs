//! The Asset Viewer's part of the Map Editor's MCP server: Claude goes through discs, folders and packages, looks at
//! what is in them and writes it to files. Changes are edits of the open map, like all others.

use std::path::PathBuf;

use gpui_kit::App;
use map_editor::{
    media::movie::{self, Frames},
    picture::Picture,
    places::{self, Place, View},
    render,
    scene::Scene,
    zipper::package::Package,
};
use serde_json::{Value, json};

use super::{maps, tools};
use crate::platform::ai_tools::{
    AiTool, Answer, Answered, Risk, arg, array, need, number, object, string,
};

fn whole(description: &str) -> Value {
    json!({ "type": "integer", "description": description })
}

/// The place a tool is asked about.
fn place(args: &Value) -> Result<Place, String> {
    let mut place = Place::of(&PathBuf::from(need(args, "path")?));
    let inner = args["inner"].as_array();
    for v in inner.into_iter().flatten() {
        let i = v.as_u64().ok_or("\"inner\" is a list of whole numbers.")?;
        place.inner.push(i as usize);
    }
    Ok(place)
}

/// The package a place is in, when it is open: with its edits.
fn open_one(place: &Place, cx: &App) -> Option<Package> {
    let path = place.package();
    let map = maps::list(cx)
        .into_iter()
        .find(|m| m.read(cx).session.path() == path)?;
    Some(map.read(cx).session.package.clone())
}

/// How an edit names what is at a place.
fn record(place: &Place, open: Option<&Package>) -> Option<Value> {
    let (file, inner) = match place.package() == place.path {
        true => {
            let (first, rest) = place.inner.split_first()?;
            (
                places::name(&Place::of(&place.path).record(*first), open).ok()?,
                rest,
            )
        }
        false => {
            let name = place.path.file_name()?;
            (name.to_string_lossy().into_owned(), &place.inner[..])
        }
    };
    Some(json!({ "file": file, "inner": inner }))
}

fn browse(place: &Place, open: Option<&Package>, args: &Value) -> Result<Value, String> {
    let kind = places::kind(place, open)?;
    let query = args["query"].as_str().unwrap_or_default().to_lowercase();
    let only = args["kind"].as_str().map(str::to_lowercase);
    let mut all = places::list(place, open)?;
    all.retain(|e| {
        e.name.to_lowercase().contains(&query)
            && only
                .as_ref()
                .is_none_or(|k| e.kind.name().to_lowercase() == *k)
    });
    let from = args["offset"].as_u64().unwrap_or(0) as usize;
    let most = args["limit"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
    let total = all.len();
    let entries: Vec<Value> = all
        .into_iter()
        .skip(from)
        .take(most)
        .map(|e| {
            let mut out = json!({ "name": e.name, "kind": e.kind.name() });
            if e.size > 0 {
                out["size"] = json!(e.size);
            }
            if !e.detail.is_empty() {
                out["detail"] = json!(e.detail);
            }
            // A model, texture or clip of the package is asked of the tools for those, by its name.
            if e.thing.is_none() {
                out["path"] = json!(e.place.path);
                if !e.place.inner.is_empty() {
                    out["inner"] = json!(e.place.inner);
                }
            }
            out
        })
        .collect();
    let mut out = json!({
        "name": places::name(place, open)?, "kind": kind.name(), "total": total, "entries": entries,
    });
    if from + most < total {
        out["nextOffset"] = json!(from + most);
    }
    Ok(out)
}

fn preview(place: &Place, open: Option<&Package>, args: &Value) -> Result<Answer, String> {
    let look = places::look(place, open)?;
    let mut said = places::describe(&look, open, args)?;
    if let Some(r) = record(place, open) {
        said["record"] = r;
    }
    let mut png = None;
    match &look.view {
        View::Picture(p) => png = tools::png(p.width, p.height, p.rgba.clone()),
        View::Icon(i) => {
            let scene = Scene::of_icon(i);
            let mut view = render::View::default();
            (view.camera.yaw, view.camera.pitch) = (20., -12.);
            view.camera.frame(scene.min, scene.max);
            png = tools::picture(&scene, &view)?.png;
        }
        View::Movie(m) => match movie::ffmpeg() {
            None => said["note"] = "Its pictures are shown when ffmpeg is installed.".into(),
            Some(tool) => {
                let from = args["time"].as_f64().unwrap_or(m.seconds as f64 / 3.);
                let mut frames = Frames::open(&tool, &place.path, m, from as f32, 640)?;
                if let Some(mut d) = frames.next_frame() {
                    for c in d.as_chunks_mut::<4>().0 {
                        c.swap(0, 2);
                    }
                    let [w, h] = frames.size;
                    png = tools::png(w, h, d);
                }
            }
        },
        _ => {}
    }
    Ok(Answer {
        text: said.to_string(),
        png,
    })
}

fn extract(place: &Place, open: Option<&Package>, args: &Value) -> Result<Answer, String> {
    let to = PathBuf::from(need(args, "outputPath")?);
    let format = arg(args, "format").unwrap_or_else(|| "raw".into());
    let view = || places::look(place, open).map(|l| l.view);
    let wrong = || format!("That is nothing that can be written as {format}.");
    let data = match format.as_str() {
        "raw" => places::bytes(place, open)?.to_vec(),
        "png" => match view()? {
            View::Picture(p) => Picture::to_png(&p)?,
            _ => return Err(wrong()),
        },
        "wav" => match (view()?, args["sound"].as_u64()) {
            (View::Sound(s), _) => s.to_wav(),
            (View::Bank(d, all), Some(i)) => {
                let i = (i as usize).checked_sub(1);
                let part = i.and_then(|i| all.get(i));
                let part = part.ok_or_else(|| format!("The bank has {} sounds.", all.len()))?;
                let rate = args["rate"].as_u64().unwrap_or(bank_rate()) as u32;
                map_editor::media::sound::of_bank(&d, *part, rate).to_wav()
            }
            (View::Bank(..), None) => {
                return Err("Pass sound: which of the bank's sounds, from 1.".into());
            }
            _ => return Err(wrong()),
        },
        "mp4" => {
            let View::Movie(_) = view()? else {
                return Err(wrong());
            };
            let tool = movie::ffmpeg()
                .ok_or("Films are converted with ffmpeg, which is not installed.")?;
            movie::to_mp4(&tool, &place.path, &to)?;
            return Ok(Answer::from(format!("Wrote {}.", to.display())));
        }
        _ => return Err("format is raw, png, wav or mp4.".into()),
    };
    std::fs::write(&to, &data).map_err(|e| format!("{}: {e}", to.display()))?;
    let said = format!("Wrote {}: {} bytes.", to.display(), data.len());
    Ok(Answer::from(said))
}

/// The rate a bank's sounds are taken to have.
fn bank_rate() -> u64 {
    map_editor::media::sound::RATE.into()
}

type Work = fn(&Place, Option<&Package>, &Value) -> Result<Answer, String>;

/// Does a tool's work off the UI thread, on the package as it is now.
fn run(args: Value, cx: &mut App, done: Answered, work: Work) {
    let place = match place(&args) {
        Ok(p) => p,
        Err(e) => return done(Err(e), cx),
    };
    let open = open_one(&place, cx);
    let work = cx
        .background_executor()
        .spawn(async move { work(&place, open.as_ref(), &args) });
    cx.spawn(async move |cx| {
        let answer = work.await;
        cx.update(|cx| done(answer, cx))
    })
    .detach();
}

pub fn tools() -> Vec<AiTool> {
    let path = || {
        string(
            "The folder, .iso, package or file. What is in a disc image goes on after it: C:/game.iso/RUN/MP1.ZDB.",
        )
    };
    let inner = || {
        array(
            "The way into the file, as assets_browse answers it.",
            whole("A record."),
        )
    };
    vec![
        AiTool::pictured(
            "assets_browse",
            Risk::Read,
            "What is in a folder, a disc image (.iso), a package or an archive in one, however deep: names, kinds and sizes, with the \
             path and inner that lead on, also for assets_preview and assets_extract. An open map is read with its edits.",
            object(
                json!({
                    "path": path(), "inner": inner(),
                    "query": string("Only what has this in its name."),
                    "kind": string("Only this kind, as the answer names them: table, sound, movie, picture…"),
                    "offset": whole("Where to go on, for more."),
                    "limit": whole("How many at most (200)."),
                }),
                &["path"],
            ),
            |args, cx, done| {
                run(args, cx, done, |place, open, args| {
                    Ok(Answer::from(browse(place, open, args)?.to_string()))
                })
            },
        ),
        AiTool::pictured(
            "assets_preview",
            Risk::Read,
            "What a file or record is and holds: a table's values with their atoms, a scene's nodes, AI maps, clutter, effects, a save's \
             title and icon, a program's sections and texts, a picture, a film's picture at a time. \"record\" in the answer is how \
             assets_edit names it (editRecord), in a session of its package.",
            object(
                json!({
                    "path": path(), "inner": inner(),
                    "query": string("Only lines with this in their name."),
                    "atom": whole("Of a table, only this value and what is in it."),
                    "depth": whole("How deep a table is shown (4)."),
                    "effect": string("The whole of this effect."),
                    "time": number("Of a film, the second to show."),
                    "offset": whole("Where to go on, for more."),
                    "limit": whole("How many lines at most (200)."),
                }),
                &["path"],
            ),
            |args, cx, done| run(args, cx, done, preview),
        ),
        AiTool::pictured(
            "assets_extract",
            Risk::Write,
            "Writes a file or record to a file on the computer: its bytes as they are, or a picture as PNG, a sound as WAV, a film as MP4.",
            object(
                json!({
                    "path": path(), "inner": inner(),
                    "outputPath": string("The file to write."),
                    "format": { "type": "string", "enum": ["raw", "png", "wav", "mp4"], "description": "As what (raw)." },
                    "sound": whole("Of a bank, which sound, from 1."),
                    "rate": whole("Of a bank, how many samples a second its sounds have."),
                }),
                &["path", "outputPath"],
            ),
            |args, cx, done| run(args, cx, done, extract),
        ),
    ]
}
