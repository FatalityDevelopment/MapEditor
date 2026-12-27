//! The Map Editor's MCP server: what Claude can do with a map. The tools have the names and arguments they had in the
//! SOCOM Map Builder, and work on the maps that are open here, so what Claude changes shows on the page at once.

use std::{path::PathBuf, sync::Arc, time::Duration};

use gpui_kit::{App, Entity};
use map_editor::{
    matrix::{Vec3, position_of},
    models, ops, people, prefabs,
    render::{self, Camera, Light, View},
    scene::{Layer, Scene, Target},
    session,
    zipper::{
        collision, effects,
        geo::At,
        mission, motion,
        pack::{self, Pack},
        package::Package,
    },
};
use serde_json::{Value, json};

use super::{
    maps::{self, Map},
    model_view::Named,
};
use crate::{
    base::base64::encode as base64,
    platform::ai_tools::{
        self, AiTool, Answer, Risk, arg, array, boolean, count, flag, need, number, object, string,
    },
};

pub const INSTRUCTIONS: &str = "MapEditor: SOCOM II maps (a .ZDB, or a folder with its files), and those of other \
games: SOCOM (a folder of the disc's), SOCOM 3 and Combined Assault (RUN/<hash>.ZAR, or RUN/<LOCATION>), Fireteam Bravo 1 and 2 (a map's folder), \
Fireteam Bravo 3 (the disc, or a level's .SSG), Star Wars: Battlefront (the disc, or a .LVL), Grand Theft Auto: San Andreas (the disc, an .IMG, or a .DFF). \
Those hold several missions or maps, which assets_choose_map goes between, and take fewer edits: moveInstance {placedIndex, position?, yaw?, scale?, \
matrix?}, movePoint, setPoint {name, newName?, position?} and mapTable. San Andreas takes moveInstance {placedIndex, ..., followLod?: false \
to leave what stands for it far away}, duplicateInstance, placeInstance {model, position, yaw?}, deleteInstance, and for models setVertices, \
transformVertices, tintVertexColors, retexture, moveFrame {model, frame, position} (in the game's space, Z up) and setMaterial {model, geometry, \
material, color?: [r, g, b, a], texture?}, by the parts assets_describe_model has. \
Start with assets_sessions for what the user has open, or assets_open a path. assets_map_scene lists what the map places \
with the geoIndex or clutterIndex (placedIndex in maps of other games) edits take; deleting, copying or placing shifts the indices after it, so read them again \
afterwards. Make changes with assets_edit (several at once with op batch, one undo step); they show in the user's window at \
once and are only written by assets_save, which needs the user's word. Look at the result with assets_view, and run \
assets_validate before saving. Y is up; positions are [x, y, z]; yaw is in degrees about Y.";

const MODEL_EDITS: &str = "\n\
Models (archive? names the file when several have the name; chunks? are the geometryOffsets of assets_model_mesh, all when left out):\n\
- {op: setVertices, model, chunks: [{geometryOffset, vertices: [{i, position?, uv?, color?, normal?}]}]}; {op: transformVertices, model, \
translate?, rotate? (degrees about X, Y, Z), scale?, pivot?, matrix?, chunks?, vertices?: {geometryOffset: [i]}}; {op: flipFaces, model, \
chunks?}; {op: deleteFaces | duplicateFaces | extrudeFaces, model, faces: [{offset, triangles: [i]}], matrix?, distance?}\n\
- {op: addMesh, model, texture, visual?, replace?, simplify? (0.05 to 1), uvTile? (units a repeat) or uvScale?, and one of shapes, obj, objPath, \
mesh {positions, triangles, normals?, uvs?, colors?}, primitive {kind: cube | plane, size, center}}. shapes are {kind, material (0-7, a \
column of the texture made by addTexture's materials) or uvRect [u0, v0, u1, v1], ...}: lathe {profile: [[at, radius]], axis?, center?, \
segments?, squash?, caps?}, cylinder {start, end, radius, radiusEnd?, axis?}, ring {at, inner, outer, thickness}, sphere {radius, center, \
scale?}, box {min, max, radius?, puff?, lean?, faceUv?}, strap {path, width, thickness, around | outward}; each with subdivide?, crease?, noise?\n\
- {op: bakeLighting, model, scale? (0.5), tint?}: the map's light in its colours; {op: bakeOcclusion, model, strength?, distance?, rays?}; \
{op: tintVertexColors, model, multiply?, add?, alpha?, visual?, texture?} (128 is full colour)\n\
- {op: newProp | newWeapon, template, name}: a copy to change; {op: importModel, source (a package's path), name, archive?, targetArchive?, \
newName?}: with its textures; {op: fitBounds, model}: its box, after its shape changed; {op: hideVisual, model, visuals}\n\
Characters with bones (MESH_seal_A_woodland_LO) have edits of their own, which do the same to the one with less detail (lowDetail: false \
leaves it) and answer a check of what stretched; look at the result with assets_view:\n\
- {op: addCharacterMesh, model, texture, bone? (moves with it alone; without, it bends with the body under it), conform?: true or {offset \
(0.06), reach (0.5)} to fit it onto this body, lowDetail? (0.05 to 1, 0.5)} and a shape as addMesh takes, in the model's space at rest\n\
- {op: scaleBones, model, bones: {name: number | {scale?, thickness?, length?}}}; {op: transformCharacter, model, translate?, rotate?, \
scale?, pivot?, matrix?, bones?: [names], texture?, section?}; {op: removeCharacterSection, model, texture | section}; {op: \
setSkinWeights, model, vertices: [{group, vertex, weights: {bone: number}}]}; {op: applyCharacterPreset, model, preset}\n\
Clips (the package's own are in MOTION_S.ZAR; shared ones have to be copied first):\n\
- {op: addAnimation, name, from? (seal_stand), fromSource?: package | shared, after?, frames?, duration?}; {op: deleteAnimation, name}; \
{op: renameAnimation, name, newName}; {op: setAnimation, name, frames?, duration?, bones?: [{name, positions?: [[x, y, z]], rotations?: \
[[x, y, z, w]]}]} with 1 key or one a frame; {op: setAnimationKey, name, bone, frame | allFrames: true, position?, rotation?}: under its parent\n\
- {op: setEffectField, effect, offset, field, value}: an argument of an instruction, as assets_effects shows them\n\
Textures:\n\
- {op: addTexture, name, imagePath | pngBase64 | materials: [{color | light, dark?}], width?, height?, maxSize?, paletteId?, namespace?}; \
{op: replaceTexture, texture, imagePath | pngBase64, namespace?}; {op: importTexture, source, name, newName?}; {op: retexture, model, \
from, to, visual?}; {op: addPalette, imagePath}; {op: setPalette, archive, id, imagePath | colors: 256 [r, g, b, a]}\n\
- {op: paintTexture, model, texture, regions: [{parts: [names from assets_uv_layout] | all: true, color?, fill?, strength?, uv?: [u0, v0, u1, \
v1], grit?: {weave?, grime?, wear?, stitch?, scale?, seed?}}]}";

const EDITS: &str = "Makes one edit, which can be undone; nothing is written to disk until assets_save. op is an object:\n\
- {op: moveInstance, geoIndex, position?, yaw?, scale?, matrix?}: a placed prop, in the world's space\n\
- {op: duplicateInstance, geoIndex, position?, yaw?, scale?, name?}: answers newGeoIndex\n\
- {op: placeInstance, model, position, yaw?, scale?, name?, templateGeoIndex?}: a new prop of any of the package's models, \
made from the placed prop nearest to it; answers newGeoIndex\n\
- {op: deleteInstance, geoIndex}\n\
- {op: replaceModel, model, things: [{geoIndex} or {clutterIndex}]}: another model where they are, with their places, turns, sizes \
and names; read the indices again afterwards\n\
- {op: moveClutter, clutterIndex, position?, yaw?, scale?}, {op: addClutter, model, position, yaw?, scale?} (answers \
newClutterIndex), {op: deleteClutter, clutterIndex}: trees, bushes, grass and rocks, which have one scale for all directions\n\
- {op: movePoint, name, position}, {op: setPoint, name, newName?, team?, kind?, position?}, {op: addPoint, name, kind, \
position, team?}, {op: removePoint, name}: starts and waypoints; kind is start, waypoint or other; their height is the floor's\n\
- {op: setCollision, model, shape?: box | mesh | definition | none, boxes?: [{min, max}], like?, material?, bottom?}: what is \
solid of a model, wherever it is placed; {op: clearCollision, geoIndices? | visuals? | area?: [minX, minZ, maxX, maxZ] | all?, \
references?}: the world's own ground and walls, with the props' too for references: true\n\
- {op: traversalFace, geoIndex, profile: climb | ladder, side: +X | -X | +Z | -Z, or face from assets_map_actions}: makes a side \
climbable; {op: addLadder, position (its foot), top, yaw? (the way it faces, 0 is +Z), width?, name?}\n\
- {op: fitGrid, map?, floor?: lowest | highest}: sets where the AI can walk by what is solid now\n\
- {op: mapAction, row (-1 adds one), fields: {node: [name], range?: [n], elevation?, points?, team?, anim?: [..], valve?, bitmap?, \
descriptor?, type?, one_shot?: [], tcm?: []}, renamePlacement? (a prop's geoIndex, to give it the node's name)}, without fields it \
deletes the row; {op: clearActions, dangling?: true for only those on what is gone}\n\
- {op: mapTable, table, path, values}: one field of a mission table (assets_map_tables), as many values as it has and of their types; \
{op: mapText, key, text}\n\
- {op: placePrefab, prefab, position, yaw?}\n\
- {op: clearMap, props?, clutter?, world?, collision?, actions?: false to leave them, keepModels?, keepVisuals?}: a blank map; \
{op: pruneAssets, models?, textures?: false to leave them, keep?: [names]}: takes out what nothing uses\n\
- {op: batch, ops: [...]}: all of them as one step, or none when one fails; indices are those after the ones before it\n\
- {op: editRecord, file, inner?, edit}: one thing in a file, or in the record inner leads to, as assets_browse gives them in \
\"record\". edit is {kind: tableSet, atom, value} | {kind: tableDuplicate | tableRemove, atom} (atoms as assets_preview shows \
them) | {kind: aiMap, map, name?, min?, max?, scale?} | {kind: text, text} | {kind: bytes, offset, hex} | {kind: picture, \
imagePath | pngBase64} (a loading screen or a save's icon) | {kind: saveTitle, lines?, icons?} | {kind: node, record, matrix?, min?, \
max?, kindWord?, flags?} | {kind: modelName, record, name}\n\
- {op: replaceRecord, file, inner?, path}, {op: addRecord, file, inner?, path, name?}, {op: removeRecord, file, inner}: whole \
records, from files\n\
dryRun: true in any of them only tells what it would do. label names the step for undo.";

pub fn text(v: Value) -> String {
    v.to_string()
}

pub fn map(args: &Value, cx: &App) -> Result<Entity<Map>, String> {
    maps::find(arg(args, "session").as_deref(), cx)
}

/// A tool that reads a map and answers at once.
fn reads(
    name: &'static str,
    description: &'static str,
    mut properties: Value,
    required: &[&str],
    read: impl Fn(&Map, &Value) -> Result<Value, String> + 'static,
) -> AiTool {
    properties["session"] = session_arg();
    let input = object(properties, required);
    AiTool::sync(name, Risk::Read, description, input, move |args, cx| {
        let map = map(args, cx)?;
        read(map.read(cx), args).map(text)
    })
}

pub fn session_arg() -> Value {
    string("The map: its session id or path. Not needed while one is open.")
}

/// Every tool of the editor.
pub fn all() -> Vec<AiTool> {
    let mut list = tools();
    list.extend(super::asset_tools::tools());
    list
}

pub fn activate(cx: &mut App) {
    for tool in all() {
        ai_tools::register(cx, tool);
    }
}

fn tools() -> Vec<AiTool> {
    let mut out = vec![
        AiTool::new(
            "assets_open",
            Risk::Write,
            "Opens a map in the Map Editor, for the user to see too: SOCOM II's .ZDB or .CDB, a folder with the map's files, one of \
             those files, or a map or disc of another game. Answers its session id and what it holds. A map that is open already keeps its session and edits.",
            object(
                json!({ "path": string("The file, or the folder.") }),
                &["path"],
            ),
            |args, cx, done| {
                let path = match need(&args, "path") {
                    Ok(p) => PathBuf::from(p),
                    Err(e) => return done(Err(e), cx),
                };
                maps::open(path, cx, move |map, cx| {
                    let map = match map {
                        Ok(map) => map,
                        Err(e) => return done(Err(e), cx),
                    };
                    let path = map.read(cx).session.path().to_owned();
                    let window = cx.active_window().or_else(|| cx.windows().first().copied());
                    if let Some(window) = window {
                        let _ = window.update(cx, |_, window, cx| super::show(&path, window, cx));
                    }
                    let m = map.read(cx);
                    let status = m.session.status(&m.id);
                    done(Ok(text(status)), cx)
                })
            },
        ),
        AiTool::sync(
            "assets_sessions",
            Risk::Read,
            "The maps that are open, the user's among them: session id, path, revision, files with unsaved edits, what undo takes back.",
            object(json!({}), &[]),
            |_, cx| {
                let list: Value = maps::list(cx)
                    .iter()
                    .map(|m| {
                        let m = m.read(cx);
                        m.session.status(&m.id)
                    })
                    .collect();
                Ok(text(list))
            },
        ),
        reads(
            "assets_status",
            "A map's state: path, revision, files with unsaved edits, what undo and redo would do, and how many models of each kind it has.",
            json!({}),
            &[],
            |m, _| Ok(m.session.status(&m.id)),
        ),
        AiTool::sync(
            "assets_choose_map",
            Risk::Write,
            "Goes to another map or mission of a package that holds several, or part of San Andreas' map, for the user to see too. \
             assets_status lists them as maps. Edits stay.",
            object(
                json!({
                    "session": string("The map's session."), "map": string("Its name, as assets_status has it."),
                    "hour": number("The hour to look at it, from 0 to 23, in San Andreas: some things are only there by night."),
                }),
                &[],
            ),
            |args, cx| {
                let map = map(args, cx)?;
                let (id, hour) = (arg(args, "map"), args["hour"].as_u64());
                if id.is_none() && hour.is_none() {
                    return Err("Give \"map\", \"hour\" or both.".into());
                }
                map.update(cx, |m, cx| {
                    if let Some(id) = id {
                        m.go(&id, cx)?;
                    }
                    if let Some(hour) = hour {
                        m.set_hour(hour as u32, cx)?;
                    }
                    Ok(text(m.session.status(&m.id)))
                })
            },
        ),
        reads(
            "assets_history",
            "The edits that can be undone and redone, the last first, with the files each changed.",
            json!({}),
            &[],
            |m, _| Ok(m.session.history()),
        ),
        reads(
            "assets_map_scene",
            "What the map places: kind (model: the map itself; reference: a prop; clutter: trees, bushes, grass, rocks), model, position, \
             yaw, scale, matrix, whether it is movable, and the geoIndex, clutterIndex or placedIndex assets_edit takes. When more match, nextOffset is where to go on.",
            json!({
                "kind": { "type": "string", "enum": ["model", "reference", "visuals", "clutter", "sky"], "description": "Only this kind." },
                "query": string("Only what has this in its model's name or path."),
                "limit": number("How many at most (default 500, up to 5000)."),
                "offset": number("Skip this many (a previous answer's nextOffset)."),
            }),
            &[],
            |m, args| m.session.map_scene(args),
        ),
        reads(
            "assets_map_points",
            "The map's starts and waypoints (name, team, kind, place, cell) and the AI map they are on, with its bounds.",
            json!({}),
            &[],
            |m, _| m.session.map_points(),
        ),
        reads(
            "assets_list_models",
            "The package's models: file, name, kind (prop, world, sky, weapon, character, library), size. A prop or library model can be placed.",
            json!({
                "kind": string("Only this kind."),
                "query": string("Only names with this in them."),
                "archive": string("Only this file's (M51_MDL.ZED)."),
            }),
            &[],
            |m, args| Ok(m.session.list_models(args)),
        ),
        reads(
            "assets_describe_model",
            "What a model draws: each part's texture and how many vertices and triangles, and where the scene defines it.",
            json!({ "model": string("Its name."), "archive": string("Its file, when several have the name.") }),
            &["model"],
            |m, args| {
                m.session
                    .describe_model(&need(args, "model")?, arg(args, "archive").as_deref())
            },
        ),
        reads(
            "assets_list_textures",
            "The textures: name, file, size, bits a pixel, palette. San Andreas has too many for one answer: ask for those of a model, \
             or by a part of their names.",
            json!({
                "model": string("Only those this model can be drawn with, in San Andreas."),
                "archive": string("The model's file, when several have one of the name."),
                "query": string("Only those with this in their names."),
            }),
            &[],
            |m, args| m.session.list_textures(args),
        ),
        reads(
            "assets_list_palettes",
            "Every palette: number, file, bits a colour, and the textures drawn with it.",
            json!({}),
            &[],
            |m, _| Ok(session::list_palettes(&m.session.package)),
        ),
        reads(
            "assets_validate",
            "Checks a map: props and clutter whose model is missing, broken placements, points of the same name, no starts, things \
             outside the AI map, props that are not solid, missing textures. ok is false when there are errors.",
            json!({ "vramBudget": number("Warn when the textures take more bytes than this.") }),
            &[],
            |m, args| {
                let budget = args["vramBudget"].as_u64();
                Ok(m.session.validate(budget))
            },
        ),
    ];
    out.extend(mission_tools());
    out.extend(prefab_tools());
    out.extend(people_tools());
    out.extend(model_tools());
    out.extend([texture(), uv_layout(), view()]);
    out.extend(changes());
    out
}

fn model_tools() -> Vec<AiTool> {
    let model = || {
        json!({
            "model": string("Its name."), "archive": string("Its file, when several have the name."),
        })
    };
    let mut mesh = model();
    mesh["arrays"] = boolean("Every vertex and face too: large.");
    let mut export = model();
    export["folder"] = string("Where to write it.");
    let mut game = export.clone();
    game["name"] = string("What it is called in the other game (letters, digits and _).");
    game["pack"] = string("SOCOM II: the pack's name, m and up to 6 letters and digits.");
    game["clips"] = array(
        "Names of clips to take along, for a character.",
        json!({ "type": "string" }),
    );
    game["maxTextureSize"] =
        number("SOCOM II: the widest an object's textures are (default 64; memory is scarce).");
    vec![
        reads(
            "assets_model_mesh",
            "A model's batches: geometryOffset (what edits take as a chunk), visual, texture, how many vertices and triangles. arrays: true \
             adds the positions, normals, uvs, colours (128 is full) and faces, in the model's space.",
            mesh,
            &["model"],
            |m, args| models::mesh_json(&m.session.package, args),
        ),
        AiTool::sync(
            "assets_export_obj",
            Risk::Write,
            "Writes a model as an .obj with its .mtl and its textures as .png into a folder.",
            {
                export["session"] = session_arg();
                object(export, &["model", "folder"])
            },
            |args, cx| {
                let map = map(args, cx)?;
                let package = &map.read(cx).session.package;
                let folder = PathBuf::from(need(args, "folder")?);
                let written = models::export_obj(package, ops::model_of(package, args)?, &folder)?;
                let names: Vec<_> = written.iter().map(|p| p.display().to_string()).collect();
                Ok(format!("Wrote {}.", names.join(", ")))
            },
        ),
        AiTool::new(
            "assets_export_model",
            Risk::Write,
            "Writes a model as a package of another game: SOCOM II's as Combined Assault's (a .ZDB), others' as a memory card pack for SOCOM II \
             (<PACK>.CDB, and its files in a folder), which needs the user's SOCOM II disc in the setting mapEditor.socom2. A character can \
             take clips with it; they are fitted to the other game's bones.",
            {
                game["session"] = session_arg();
                object(game, &["model", "folder"])
            },
            |args, cx, done| {
                let asked = map(&args, cx).and_then(|map| {
                    let folder = PathBuf::from(need(&args, "folder")?);
                    let model = {
                        let package = &map.read(cx).session.package;
                        Named::of(ops::model_of(package, &args)?)
                    };
                    Ok((map, folder, model))
                });
                match asked {
                    Err(e) => done(Err(e), cx),
                    Ok((map, folder, model)) => {
                        super::export::export(&map, model, args, folder, cx, move |made, cx| {
                            let answer = made.map(|(path, mut about)| {
                                about["path"] = json!(path.display().to_string());
                                text(about)
                            });
                            done(answer, cx)
                        })
                    }
                }
            },
        ),
        AiTool::sync(
            "mesh_refine_obj",
            Risk::Write,
            "Rounds an .obj into a new one: each face becomes 4 a level, sharp edges stay. Its groups, materials and texture places stay.",
            object(
                json!({
                    "inputPath": string("The .obj."),
                    "outputPath": string("The new .obj, which must not exist."),
                    "levels": number("1 (default) or 2."),
                    "crease": number("Edges sharper than this many degrees stay (default 105)."),
                    "strength": number("How much of the way to smooth, 0 to 1 (default 0.75)."),
                    "brushes": array(
                        "Shaping first, in order: {center, radius, scale}, each [x, y, z], with a soft edge.",
                        json!({ "type": "object" }),
                    ),
                }),
                &["inputPath", "outputPath"],
            ),
            |args, _| {
                let (from, to) = (need(args, "inputPath")?, need(args, "outputPath")?);
                let source = std::fs::read_to_string(&from).map_err(|e| format!("{from}: {e}"))?;
                let (obj, before, after) = models::round_obj(&source, args)?;
                let mut file = std::fs::File::create_new(&to).map_err(|e| format!("{to}: {e}"))?;
                std::io::Write::write_all(&mut file, obj.as_bytes())
                    .map_err(|e| format!("{to}: {e}"))?;
                Ok(text(
                    json!({ "outputPath": to, "before": before, "triangles": after }),
                ))
            },
        ),
    ]
}

fn uv_layout() -> AiTool {
    AiTool::pictured(
        "assets_uv_layout",
        Risk::Read,
        "Where a model draws a texture: the texture, dimmed, with the model's triangles on it in a colour for each part, and each part's \
         colour and place. Look at it before paintTexture or a new picture.",
        object(
            json!({
                "session": session_arg(), "model": string("Its name."), "texture": string("One of its textures."),
                "archive": string("The model's file, when several have the name."),
            }),
            &["model", "texture"],
        ),
        |args, cx, done| {
            let read = || {
                let map = map(&args, cx)?;
                let (p, about) = models::uv_layout(&map.read(cx).session.package, &args)?;
                Ok(Answer {
                    text: text(about),
                    png: png(p.width, p.height, p.rgba),
                })
            };
            let answer = read();
            done(answer, cx)
        },
    )
}

fn mission_tools() -> Vec<AiTool> {
    vec![
        reads(
            "assets_map_tables",
            "The map's mission: objectives, actors (who is there, with what model, weapons and gear, where they start), AI settings, \
             the world's light and fog, extents, cameras, valves, moving textures, and the texts they use. path is what mapTable takes. \
             With table, all of one table (vehicles.rdr) as it is stored: [atom, type, value or count, items].",
            json!({ "table": string("One table, whole.") }),
            &[],
            |m, args| {
                let p = &m.session.package;
                match arg(args, "table") {
                    Some(name) => mission::raw_table(p, &name),
                    None => mission::tables(p),
                }
            },
        ),
        reads(
            "assets_map_actions",
            "What can be acted on: doors, switches, places for a bomb. rows are the actions, targets the scene's nodes they can be on \
             (with the faces traversalFace takes), then the valves, animations and icons an action can name.",
            json!({ "query": string("Only targets with this in their path.") }),
            &[],
            |m, args| {
                let mut v = mission::actions(&m.session.package)?;
                let words = arg(args, "query").unwrap_or_default().to_lowercase();
                if let Some(list) = v["targets"].as_array_mut() {
                    list.retain(|t| {
                        let path = t["path"].as_str().unwrap_or_default();
                        path.to_lowercase().contains(&words)
                    });
                }
                Ok(v)
            },
        ),
        reads(
            "assets_map_collision",
            "What is solid: how many faces the world and the props have, the props with none, and the faces in an area. With model, that \
             model's own faces in its own space.",
            json!({
                "model": string("A model, for its own faces."),
                "area": array("[minX, minZ, maxX, maxZ]: only faces whose middle is in it.", json!({ "type": "number" })),
                "maxFaces": number("How many faces to list (default 200; 0 for only the counts)."),
            }),
            &[],
            |m, args| collision::describe(&m.session.package, args),
        ),
        reads(
            "assets_character_gear",
            "Which kinds of character are drawn with a model and what each carries and wears, and all the gear there is, with its bone and place.",
            json!({ "model": string("A character's model (MESH_seal_A_woodland).") }),
            &[],
            |m, args| {
                Ok(mission::character_gear(
                    &m.session.package,
                    arg(args, "model").as_deref(),
                ))
            },
        ),
        reads(
            "assets_weapons",
            "The game's weapons from the ZWEAPON.ZAR beside the map: name, model and every setting.",
            json!({}),
            &[],
            |m, _| Ok(mission::weapons(&m.session.package)),
        ),
    ]
}

/// Characters, their clips, and what the game does beside them.
fn people_tools() -> Vec<AiTool> {
    let model = || string("The character (MESH_seal_A_woodland_LO).");
    vec![
        reads(
            "assets_list_animations",
            "The clips characters move by: the package's own, which can be edited, and those all maps share.",
            json!({
                "query": string("Only those with this in their name."),
                "source": { "type": "string", "enum": ["package", "shared"], "description": "Only those from there." },
            }),
            &[],
            |m, args| {
                let p = &m.session.package;
                let (query, source) = (arg(args, "query"), arg(args, "source"));
                let shared = motion::Library::of(p);
                Ok(motion::list_json(
                    p,
                    &shared,
                    query.as_deref(),
                    source.as_deref(),
                ))
            },
        ),
        reads(
            "assets_animation",
            "A clip: for each bone its places and turns under its parent, one for all frames or one a frame, and the effects the \
             game starts while it plays.",
            json!({
                "name": string("The clip."),
                "source": { "type": "string", "enum": ["package", "shared"], "description": "Where to take it from; the package first." },
            }),
            &["name"],
            |m, args| {
                let source = arg(args, "source");
                people::clip_json(&m.session.package, &need(args, "name")?, source.as_deref())
            },
        ),
        reads(
            "assets_effects",
            "The package's effects (muzzle flashes, shells, smoke, what clips show in a hand): without name all of them, with it one \
             with every instruction and where setEffectField finds it.",
            json!({ "name": string("One effect."), "query": string("Only those with this in their name.") }),
            &[],
            |m, args| {
                let p = &m.session.package;
                match arg(args, "name") {
                    Some(name) => {
                        let all = effects::of(p)?;
                        let e = effects::find(&all, &name);
                        let e = e.ok_or_else(|| format!("The package has no effect {name}."))?;
                        Ok(effects::json(p, e))
                    }
                    None => effects::list_json(p, &arg(args, "query").unwrap_or_default()),
                }
            },
        ),
        reads(
            "assets_weapon_fx",
            "What firing a weapon plays: its settings and its effect with all it starts. Needs the game's ZWEAPON.ZAR beside the map.",
            json!({ "weapon": string("The weapon's model or its name in the game.") }),
            &["weapon"],
            |m, args| people::weapon_effects(&m.session.package, &need(args, "weapon")?),
        ),
        reads(
            "characters_check",
            "What the edits since the last save did to a character: how far its surface stretched or folded and where, wrong weights, \
             missing textures, and how far what was added is from the body. Read the warnings before calling a character done.",
            json!({ "model": model() }),
            &["model"],
            |m, args| {
                let s = &m.session;
                let r = people::check(&s.saved(), &s.package, args)?;
                Ok(people::report_json(&r))
            },
        ),
        AiTool::sync(
            "characters_presets",
            Risk::Read,
            "The presets for characters: body shapes and gear to put on any of them with the op applyCharacterPreset. With name, one \
             with its edits.",
            object(json!({ "name": string("One preset.") }), &[]),
            |args, _| {
                let folder = maps::preset_folder();
                Ok(text(match arg(args, "name") {
                    Some(name) => people::preset(folder.as_deref(), &name)?,
                    None => people::list_presets(folder.as_deref()),
                }))
            },
        ),
        AiTool::sync(
            "characters_save_preset",
            Risk::Write,
            "Keeps edits of a character as a preset for others: addTexture, replaceTexture, paintTexture, retexture, scaleBones, \
             transformCharacter, addCharacterMesh (with conform, to fit other bodies), removeCharacterSection and setSkinWeights.",
            object(
                json!({
                    "name": string("Its name: letters, digits, spaces, _, . and -."),
                    "description": string("What it does."),
                    "ops": array("The edits, without archive and model.", json!({ "type": "object" })),
                    "replace": boolean("Write over a preset of the same name."),
                }),
                &["name", "ops"],
            ),
            |args, _| {
                let folder = maps::preset_folder().ok_or("There is no folder for presets.")?;
                let (name, about) = (need(args, "name")?, arg(args, "description"));
                let replace = flag(args, "replace") == Some(true);
                let path =
                    people::save_preset(&folder, &name, about.as_deref(), &args["ops"], replace)?;
                Ok(format!("Wrote {}.", path.display()))
            },
        ),
        AiTool::sync(
            "characters_delete_preset",
            Risk::Write,
            "Deletes a preset the user saved, for good. Only when the user asks.",
            object(json!({ "name": string("Its name.") }), &["name"]),
            |args, _| {
                let folder = maps::preset_folder().ok_or("There is no folder for presets.")?;
                let name = need(args, "name")?;
                people::delete_preset(&folder, &name)?;
                Ok(format!("Deleted {name}."))
            },
        ),
        packs(
            "characters_pack",
            "Writes a character as edited as a memory card pack that takes another's name: one the map does not load itself \
             (con_pow01 on MP10 and MP11), which the game then makes from the pack.",
            json!({ "model": model(), "donor": string("The character whose name it takes (con_pow01).") }),
            &["model", "donor", "pack"],
            |p, args| {
                let m = ops::model_of(p, args)?;
                pack::of_character(p, m, &need(args, "donor")?, &need(args, "pack")?)
            },
        ),
        packs(
            "weapons_pack",
            "Writes a weapon of the package (made with the op newWeapon) as a memory card pack that takes the place of one of the \
             game's: its model, textures and icon, and the game's tables with its name and settings. Needs the game's ZWEAPON.ZAR and \
             LOCALE folder beside the map.",
            json!({
                "model": string("The weapon's model."),
                "donor": string("The weapon it takes the place of, by its name in the game or its model."),
                "name": string("What it is called in the armoury."),
                "caption": string("Its line in the armoury (AUTOMATIC PISTOL: MODEL 18)."),
                "description": string("Its description; the name in capitals unless given."),
                "stats": { "type": "object", "description": "Fields of the weapon as assets_weapons names them (FireWait, Ammo_Capacity)." },
                "ammo": { "type": "object", "description": "Fields of its own copy of its ammunition (ImpactDamage, Stun, Piercing)." },
                "texts": { "type": "object", "description": "Other texts of the game, by their keys." },
                "icon": boolean("Draw an icon of it; true unless given."),
            }),
            &["model", "donor", "pack"],
            |p, args| {
                let m = ops::model_of(p, args)?;
                let pairs = |key: &str| -> Vec<(String, String)> {
                    let all = args[key].as_object().into_iter().flatten();
                    all.map(|(k, v)| {
                        let v = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
                        (k.clone(), v)
                    })
                    .collect()
                };
                let weapon = pack::Weapon {
                    donor: &need(args, "donor")?,
                    name: args["name"].as_str(),
                    caption: args["caption"].as_str(),
                    description: args["description"].as_str(),
                    stats: pairs("stats"),
                    ammo: pairs("ammo"),
                    texts: pairs("texts"),
                    icon: flag(args, "icon") != Some(false),
                };
                pack::of_weapon(p, m, &weapon, &need(args, "pack")?)
            },
        ),
    ]
}

/// A tool that writes a pack made of the open map.
fn packs(
    name: &'static str,
    description: &'static str,
    mut properties: Value,
    required: &[&str],
    make: impl Fn(&Package, &Value) -> Result<Pack, String> + 'static,
) -> AiTool {
    properties["session"] = session_arg();
    properties["pack"] = string("The pack's name: m and up to 6 letters and digits (mseal1).");
    properties["outputPath"] = string("The folder it goes in. Not needed for dryRun.");
    properties["folderCard"] = string("A folder memory card to put it on as well.");
    properties["dryRun"] = boolean("Only tell what would be written.");
    let input = object(properties, required);
    AiTool::sync(name, Risk::Write, description, input, move |args, cx| {
        let map = map(args, cx)?;
        let pack = make(&map.read(cx).session.package, args)?;
        let mut out = pack.json();
        if flag(args, "dryRun") != Some(true) {
            let dir = arg(args, "outputPath").map(PathBuf::from);
            let dir = dir.ok_or("Pass outputPath, the folder the pack goes in.")?;
            let card = arg(args, "folderCard").map(PathBuf::from);
            out["written"] = json!(pack.write(&need(args, "pack")?, &dir, card.as_deref())?);
        }
        Ok(text(out))
    })
}

fn prefab_tools() -> Vec<AiTool> {
    let folder =
        || maps::prefab_folder().ok_or_else(|| "There is no folder for prefabs.".to_owned());
    vec![
        AiTool::sync(
            "assets_list_prefabs",
            Risk::Read,
            "The prefabs: groups of props and clutter kept to be placed with the op placePrefab, in any map that has their models.",
            object(json!({}), &[]),
            move |_, _| Ok(text(prefabs::list(&folder()?))),
        ),
        AiTool::sync(
            "assets_save_prefab",
            Risk::Write,
            "Keeps placed props and clutter as a prefab.",
            object(
                json!({
                    "session": session_arg(),
                    "name": string("Its name: letters, digits, spaces, _, . and -."),
                    "geoIndices": array("The props.", json!({ "type": "integer" })),
                    "clutterIndices": array("The clutter.", json!({ "type": "integer" })),
                    "origin": array("[x, y, z] it is placed by; the middle on the ground unless given.", json!({ "type": "number" })),
                    "replace": boolean("Write over a prefab of the same name."),
                }),
                &["name"],
            ),
            move |args, cx| {
                let map = map(args, cx)?;
                let list = |key: &str, at: fn(usize) -> At| -> Vec<At> {
                    let all = args[key].as_array().into_iter().flatten();
                    all.filter_map(|v| v.as_u64().map(|v| at(v as usize)))
                        .collect()
                };
                let mut at = list("geoIndices", At::Geo);
                at.extend(list("clutterIndices", At::Clutter));
                let origin = place(args, "origin")?;
                let replace = flag(args, "replace") == Some(true);
                let p = &map.read(cx).session.package;
                prefabs::save(&folder()?, p, &need(args, "name")?, &at, origin, replace).map(text)
            },
        ),
        AiTool::sync(
            "assets_delete_prefab",
            Risk::Write,
            "Deletes a prefab for good. Maps it was placed in keep what was placed.",
            object(json!({ "name": string("Its name.") }), &["name"]),
            move |args, _| {
                let name = need(args, "name")?;
                prefabs::delete(&folder()?, &name)?;
                Ok(format!("Deleted {name}."))
            },
        ),
    ]
}

/// Writes a map over its own file, to another, or as a memory card pack.
fn save(args: &Value, cx: &mut App) -> Result<String, String> {
    let map = map(args, cx)?;
    let to = arg(args, "outputPath").map(PathBuf::from);
    let written = if arg(args, "mode").as_deref() == Some("pack") {
        let dir = to.ok_or("Pass outputPath, the folder the pack goes in.")?;
        let card = arg(args, "folderCard").map(PathBuf::from);
        let name = need(args, "packName")?;
        let session = &map.read(cx).session;
        session.save_pack(&name, &dir, card.as_deref())?
    } else {
        map.update(cx, |m, cx| m.save(to.as_deref(), cx))?
    };
    if written.is_empty() {
        return Ok("There were no edits to save.".into());
    }
    let names: Vec<_> = written.iter().map(|p| p.display().to_string()).collect();
    Ok(format!("Wrote {}.", names.join(", ")))
}

/// Writes a new disc image with a map's edits, off the UI thread: a whole disc is copied.
fn save_disc(args: &Value, cx: &mut App, done: ai_tools::Answered) {
    let ready = || {
        let map = map(args, cx)?;
        let to = PathBuf::from(need(args, "outputPath")?);
        Ok((map.read(cx).session.clone(), to))
    };
    let (session, to) = match ready() {
        Ok(r) => r,
        Err(e) => return done(Err(e), cx),
    };
    let from = arg(args, "sourceIso").map(PathBuf::from);
    let work = cx
        .background_executor()
        .spawn(async move { session.save_disc(from.as_deref(), &to) });
    cx.spawn(async move |cx| {
        let answer = work.await.map(|p| {
            let files: Vec<_> = p
                .files
                .iter()
                .map(|(name, moved)| json!({ "name": name, "moved": moved }))
                .collect();
            let answer = json!({ "path": p.path, "files": files, "warnings": p.warnings });
            Answer::from(text(answer))
        });
        cx.update(|cx| done(answer, cx))
    })
    .detach();
}

fn changes() -> Vec<AiTool> {
    let session = || json!({ "session": session_arg() });
    vec![
        AiTool::sync(
            "assets_edit",
            Risk::Write,
            Box::leak(format!("{EDITS}{MODEL_EDITS}").into_boxed_str()),
            object(
                json!({
                    "session": session_arg(),
                    "op": { "type": "object", "description": "The edit.", "properties": { "op": { "type": "string" } }, "required": ["op"] },
                }),
                &["op"],
            ),
            |args, cx| {
                map(args, cx)?
                    .update(cx, |m, cx| m.edit(&args["op"], cx))
                    .map(text)
            },
        ),
        AiTool::sync(
            "assets_undo",
            Risk::Write,
            "Takes back a map's last edit, whether the user or you made it.",
            object(session(), &[]),
            |args, cx| {
                let label = map(args, cx)?.update(cx, |m, cx| m.undo(cx))?;
                Ok(format!("Undone: {label}."))
            },
        ),
        AiTool::sync(
            "assets_redo",
            Risk::Write,
            "Makes the last undone edit again.",
            object(session(), &[]),
            |args, cx| {
                let label = map(args, cx)?.update(cx, |m, cx| m.redo(cx))?;
                Ok(format!("Made again: {label}."))
            },
        ),
        AiTool::pictured(
            "assets_save",
            Risk::Write,
            "Writes a map's edits, only when the user asks. mode zdb (the default) writes the map: to outputPath, or over its own file, \
             which keeps the original once as .bak. mode iso writes a new disc image to outputPath: the one the map was opened from, or \
sourceIso, with the changed files put in. mode pack writes a memory card pack <PACKNAME>.CDB with the changed files into the \
             folder outputPath, which the game loads instead of its own; folderCard is a folder memory card to put it on as well.",
            object(
                json!({
                    "session": session_arg(),
                    "mode": { "type": "string", "enum": ["zdb", "iso", "pack"], "description": "What to write." },
                    "outputPath": string("zdb: the file to write. iso: the new disc image. pack: the folder."),
                    "sourceIso": string("iso: the disc image to copy, when the map was not opened from one."),
                    "packName": string("pack: its name, m and up to 6 letters and digits (mfrst)."),
                    "folderCard": string("pack: a folder memory card to put it on."),
                }),
                &[],
            ),
            |args, cx, done| {
                let iso = arg(&args, "mode").as_deref() == Some("iso");
                match iso {
                    true => save_disc(&args, cx, done),
                    false => {
                        let said = save(&args, cx).map(Answer::from);
                        done(said, cx)
                    }
                }
            },
        ),
        AiTool::sync(
            "assets_close",
            Risk::Write,
            "Closes a map you opened that the user has no tab of. With unsaved edits it needs discard: true, and the user's word.",
            object(
                json!({ "session": session_arg(), "discard": boolean("Lose its unsaved edits.") }),
                &["session"],
            ),
            |args, cx| {
                let map = map(args, cx)?;
                let unsaved = map.read(cx).dirty.len();
                if unsaved > 0 && flag(args, "discard") != Some(true) {
                    return Err(format!(
                        "It has unsaved edits in {unsaved} files. Save it, or pass discard: true when the user agrees to lose them."
                    ));
                }
                if map.read(cx).pages > 0 {
                    return Err(
                        "The user has it open in a tab; closing that closes the map.".into(),
                    );
                }
                maps::close(&map, cx);
                Ok("Closed.".into())
            },
        ),
    ]
}

/// A picture as MCP takes it.
pub fn png(width: usize, height: usize, rgba: Vec<u8>) -> Option<String> {
    let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba)?;
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(base64(&out))
}

fn texture() -> AiTool {
    AiTool::pictured(
        "assets_texture",
        Risk::Read,
        "Shows a texture, with the palette the game draws it with.",
        object(
            json!({
                "session": session_arg(),
                "texture": string("Its name (oaktrunk.tif)."),
                "archive": string("The namespace to take it from when several have it (m51)."),
            }),
            &["texture"],
        ),
        |args, cx, done| {
            let read = || {
                let map = map(&args, cx)?;
                let from = arg(&args, "archive").map(|a| {
                    let a = a.to_lowercase();
                    a.split("_txr").next().unwrap_or_default().to_owned()
                });
                let package = &map.read(cx).session.package;
                let (t, namespace) = package.texture(&need(&args, "texture")?, from.as_deref())?;
                let h = &t.header;
                Ok(Answer {
                    text: text(json!({
                        "namespace": namespace, "width": h.width, "height": h.height, "bpp": h.bits(),
                        "palette": h.palette, "paletteFound": t.palette_found, "transparent": t.transparent,
                    })),
                    png: png(t.header.width, t.header.height, t.rgba),
                })
            };
            let answer = read();
            done(answer, cx)
        },
    )
}

/// An argument that is a place.
fn place(args: &Value, key: &str) -> Result<Option<Vec3>, String> {
    let Some(list) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let v: Vec<f32> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_f64().map(|v| v as f32))
        .collect();
    v.try_into()
        .map(Some)
        .map_err(|_| format!("{key} is [x, y, z]."))
}

/// Where to look from, for `assets_view`.
fn camera(args: &Value, scene: &Scene) -> Result<Camera, String> {
    let mut camera = Camera::framing(scene.min, scene.max);
    if let Some(yaw) = args["yaw"].as_f64() {
        camera.yaw = yaw as f32;
    }
    if let Some(pitch) = args["pitch"].as_f64() {
        camera.pitch = (pitch as f32).clamp(-89., 89.);
    }
    let on = |target: &Target| scene.item(target).map(|i| scene.items[i].matrix);
    let mut target = place(args, "target")?;
    if let Some(at) = At::of(args) {
        let i = scene.instances.iter().position(|i| i.at == at);
        let matrix = i.and_then(|i| on(&Target::Instance(i)));
        target = Some(position_of(
            &matrix.ok_or("That is not something the map draws.")?,
        ));
    } else if let Some(name) = arg(args, "point") {
        let i = scene.points.iter().position(|p| p.name == name);
        let matrix = i.and_then(|i| on(&Target::Point(i)));
        target = Some(position_of(
            &matrix.ok_or_else(|| format!("No point is named {name}."))?,
        ));
    }
    if let Some(eye) = place(args, "position")? {
        camera.eye = eye;
        if let Some(t) = target {
            camera.look_at(t);
        }
    } else if let Some(t) = target {
        let r = args["distance"].as_f64().unwrap_or(20.).max(1.) as f32 / 2.;
        camera.frame(t.map(|v| v - r / 1.8), t.map(|v| v + r / 1.8));
    } else if args.get("yaw").is_some() || args.get("pitch").is_some() {
        camera.frame(scene.min, scene.max);
    }
    Ok(camera)
}

fn view() -> AiTool {
    AiTool::pictured(
        "assets_view",
        Risk::Read,
        "Draws the map as it is now, with its unsaved edits, from where you say: from position towards target; round a target, geoIndex, \
         clutterIndex or point from distance away; or, with none of them, all of it from above. It does not move the user's view.",
        object(
            json!({
                "session": session_arg(),
                "position": array("Where to look from, [x, y, z].", number("")),
                "target": array("What to look at, [x, y, z].", number("")),
                "geoIndex": number("A placed prop to look at; it gets an outline."),
                "clutterIndex": number("A piece of clutter to look at; it gets an outline."),
                "placedIndex": number("A thing in a map of another game to look at; it gets an outline."),
                "point": string("A start or waypoint to look at."),
                "distance": number("How far from it (default 20)."),
                "yaw": number("The way to look, in degrees: 0 is along -Z, 90 along -X (default 35)."),
                "pitch": number("Degrees above the horizon (default -35: down)."),
                "collision": boolean("Show what is solid: floors green, walls orange."),
                "bright": boolean("Light it from the camera, for a dark map."),
                "sky": boolean("Draw the sky too."),
                "width": number("Pixels (default 960)."),
                "height": number("Pixels (default 600)."),
            }),
            &[],
        ),
        |args, cx, done| {
            let map = match map(&args, cx) {
                Ok(m) => m,
                Err(e) => return done(Err(e), cx),
            };
            cx.spawn(async move |cx| {
                // An edit just made may still be on its way to the scene.
                let mut ready = None;
                for _ in 0..600 {
                    ready = cx.update(|cx| {
                        let m = map.read(cx);
                        m.is_current().then(|| ready_view(&args, m))
                    });
                    if ready.is_some() {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
                let ready = ready.unwrap_or_else(|| Err("The map is still being read.".into()));
                let answer = match ready {
                    Ok((scene, view)) => {
                        cx.background_executor()
                            .spawn(async move { picture(&scene, &view) })
                            .await
                    }
                    Err(e) => Err(e),
                };
                cx.update(|cx| done(answer, cx));
            })
            .detach();
        },
    )
}

fn ready_view(args: &Value, m: &Map) -> Result<(Arc<Scene>, View), String> {
    let scene = m.scene.clone().ok_or_else(|| {
        m.problem
            .clone()
            .unwrap_or("There is no map to draw.".into())
    })?;
    let selected = At::of(args)
        .and_then(|at| scene.instances.iter().position(|i| i.at == at))
        .map(Target::Instance);
    let side = |key, default| count(args, key, default).clamp(64, 2048) as usize;
    let view = View {
        camera: camera(args, &scene)?,
        size: [side("width", 960), side("height", 600)],
        background: super::screen::BACKGROUND.into(),
        hidden: [(Layer::Sky, "sky"), (Layer::Collision, "collision")]
            .into_iter()
            .filter(|(_, key)| flag(args, key) != Some(true))
            .map(|(l, _)| l)
            .collect(),
        light: match flag(args, "bright") {
            Some(true) => Light::Studio,
            _ => Light::Baked,
        },
        selected: selected.into_iter().collect(),
        outline: super::screen::OUTLINE,
        ..View::default()
    };
    Ok((scene, view))
}

pub fn picture(scene: &Scene, view: &View) -> Result<Answer, String> {
    let frame = render::draw(scene, view);
    let [width, height] = frame.size;
    let mut rgba = frame.bgra;
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let c = view.camera;
    Ok(Answer {
        text: text(json!({ "position": c.eye, "yaw": c.yaw, "pitch": c.pitch, "fov": c.fov })),
        png: png(width, height, rgba),
    })
}
