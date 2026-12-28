<p align="center">
  <a href="https://github.com/FatalityDevelopment/CodeDesignerStudio"><img src="https://raw.githubusercontent.com/FatalityDevelopment/CodeDesignerStudio/main/docs/images/map-editor.webp" alt="An oil rig's control room in the Map Editor, with a chair selected" width="900"></a>
</p>

<h1 align="center">MapEditor</h1>

<p align="center">
  Edit the maps, models, textures and animations of the SOCOM games and others, in 3D.
</p>

<p align="center">
  <a href="#get-started">Get started</a> ·
  <a href="#using-it">Using it</a> ·
  <a href="#with-an-ai-agent">With an AI agent</a> ·
  <a href="#the-code">The code</a> ·
  <a href="https://github.com/FatalityDevelopment/CodeDesignerStudio">Code Designer Studio</a>
</p>

*A SOCOM II map, here in a tab of Code Designer Studio. MapEditor also runs by itself, in its own window.*

Opens, edits and saves the maps, models, textures and animations of:

- SOCOM II, in full: SOCOM Map Builder, rewritten in Rust as a Windows program;
- SOCOM, SOCOM 3, Combined Assault, Fireteam Bravo 1, 2 and 3, Star Wars: Battlefront and Grand Theft Auto: San Andreas,
  with fewer edits. Their models can be exported to SOCOM II.

No game files are in this repository: open your own disc images.

![A crane in the Model Editor, with its texture underneath](https://raw.githubusercontent.com/FatalityDevelopment/CodeDesignerStudio/main/docs/images/model-editor.webp)

*The Model Editor: a crane's shape, and its texture underneath.*

## Get started

You need Windows and [Rust](https://rustup.rs).

```powershell
git clone https://github.com/FatalityDevelopment/MapEditor
cd MapEditor
cargo run --release
```

Then choose **File > Open Disc or Asset File…** and pick your own disc image. It is also built into
[Code Designer Studio](https://github.com/FatalityDevelopment/CodeDesignerStudio).

## Using it

`MapEditor.exe [file, folder or disc image]...`, or File > Open Map… (Ctrl+O) and Open Disc or Asset File…. One MapEditor runs at a
time: starting it again opens the files in the one that is open.

- **The map**, in 3D. What it places, its models and its problems are listed on the left; what is selected is moved,
  turned and scaled with its handles or by numbers, copied, deleted, and any of the package's props is placed with a
  click. Undo and redo, Save (the original stays once as .bak), Save to a Copy, and Save as Memory Card Pack.
- Shift and drag (or Shift+click) works on several things at once: moved, turned, scaled, lined up, stood on the
  ground, hidden, copied to another map or kept as a prefab. Drags keep to a grid, the ground or corners as the Snap
  menu says. A model is placed with a click (P) or painted with a brush (B). The panels on the right have what is
  selected, the map's actions, its mission (objectives, actors, weapons, texts) and every edit made; the View menu
  has the layers, what is solid among them, shading, light, bookmarks and walking. M measures.
- Ctrl+A selects everything placed, Shift+click in the list all rows between. Ctrl and the arrows move the selection a
  step of the grid, as the view is turned, Ctrl+Page Up and Page Down up and down. What is pasted where the original is
  not in sight comes to the middle of the view. The View and Snap menus are as they were left when a map is opened.
- The Item panel makes copies of what is selected in a row, each a step on from the one before: with a turn they go round,
  with a step up too they are a spiral stair, and they follow the ground when asked. Vary turns and sizes things by
  chance, and Replace… puts another model where they are, with their names, so that the map's actions still find them.
- N is the minimap. It turns with the view or keeps north up, the wheel goes nearer and farther, and the mouse on a mark
  says what it is. A click on a mark goes to it and selects or opens it; a click elsewhere goes there, and a drag takes
  the camera along. The marks of actions and objectives in the view open what they are of; several in one place are one,
  with their number, and each click goes on to the next.
- **Models**: double-click a prop, or Open Models…. 1 to 5 choose what a click takes (the model, a drawing, a batch,
  vertices, faces); it is moved, turned and scaled as on the map, extruded, inset (I), copied, mirrored and added to
  with shapes or an OBJ. The UV editor is under it. P paints the model's colours, T its texture, B what of a character
  follows a bone; [ and ] size the brush, and Ctrl+click takes the colour under it. Textures are
  replaced, added, imported and exported as PNG, and palettes changed colour by colour.
- **Animations** and characters: Open Animations….
- **Discs**: Open Disc or Asset File… browses an image down to its records. Save to a New Disc Image writes a copy of the
  disc with the edits, and Play in the Emulator starts one: Settings > Play in the Emulator says which emulator,
  and with what.
- **Background**: dark, or blueprint paper with a grid (View > Blueprint Background).
- Unsaved edits are kept every few minutes (Map Editor: Autosave Minutes) and offered again after a crash.

Settings (Ctrl+,), keyboard shortcuts, prefabs and presets are in `%APPDATA%\MapEditor`. When it starts for the first
time it copies there what the Map Editor of Code Designer Studio kept.

## With an AI agent

`MapEditor.exe mcp` is an MCP server on standard input and output. Its tools (`assets_open`, `assets_edit`,
`assets_view`, …) work in the MapEditor that is open, on the same map and with the same undo as the user, and open it
when it is not; the `ui_*` ones look at the window and use it. For Claude Code:

```powershell
claude mcp add map-editor -- C:\path\to\MapEditor.exe mcp
```

Code Designer Studio lists it by itself (its Map Editor pack) once it knows where the program is.

The open MapEditor listens on loopback only, and `%APPDATA%\MapEditor\mcp.json` has its port and a token of that run.

## The code

- `crates/map-editor`: the file formats, packages, edits, undo, saving and the 3D renderer, which know nothing of the
  UI. Its tests make their own small maps.
- `src/base`: icons, safe file writes, storage; no knowledge of the workbench.
- `src/platform`: the registries: commands, menus, keybindings, settings, editors, notifications, AI tools.
- `src/workbench`: draws what is registered, looking like VS Code: title bar, tabs, panel, quick input.
- `src/contrib`: the features. `map_editor/` has the pages, `mcp.rs` and `mcp_app.rs` the MCP server.

It is also a library (`src/lib.rs`): Code Designer Studio builds the editor in and shows it in its own tabs. It gives a
`Host` (`src/platform/host.rs`), which answers what the editor asks of its window, and takes over the pages, commands
and AI tools the editor registered (`map_editor::activate_in`).

The 3D views are drawn by the CPU, across all cores, into an image GPUI shows: GPUI offers no surface for one's own
GPU drawing on Windows. The renderer is behind one function (`render::draw`), so a GPU one can take its place.

```powershell
cargo run --release
cargo fmt --all --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace
```

GitHub runs the checks on every pull request.

## Licence

GPL-3.0, see [LICENSE](LICENSE). The games shown belong to their owners.
