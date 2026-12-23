# MapEditor

A Windows program (Rust + GPUI) that edits the maps, models, textures and animations of the SOCOM games and others. It is a
program of its own, and a library: Code Designer Studio builds the editor in and shows it in its own tabs. See README.md
for the layout.

## Rules for AI assistants

- **Commit identity:** the git author and committer of every commit are `TylerDev888 <212452325+TylerDev888@users.noreply.github.com>`.
  Claude/AI must not appear anywhere in the repository's history: not as author or committer, not in `Co-Authored-By`
  trailers, commit messages or PR descriptions. Set `git config user.name TylerDev888`, `git config user.email
  212452325+TylerDev888@users.noreply.github.com` and `git config commit.gpgsign false` before committing, and check with
  `git log -1 --format='%an <%ae> / %cn <%ce>'`.
- Before a commit: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace`. Every commit builds and passes on its own.
- **The workbench owns no feature.** Features live in `src/contrib/` and use the registries in `src/platform/`; formats,
  edits and drawing go in `crates/map-editor`, which has no UI.
- **The editor works in both.** What it needs of its window goes through `platform/`, which hands it to Studio when it is
  the host (`platform/host.rs`). A change to that file, or to what the registries hold, needs Studio's
  `native/src/contrib/map_editor.rs` changed with it.
- Never commit game files, or anything made from them. Tests build their own packages in code.
- Look like VS Code: its command ids, default keybindings, codicons and colours.
- No UI frameworks besides GPUI; small dependencies, exact versions. UI state per user goes through `base/storage.rs`.
- The MCP listener stays on loopback, and takes no call without its token.
