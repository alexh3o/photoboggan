<!-- verified: 1993e20 | sources: scripts/gen-docs.mjs, AGENTS.md -->
# Developer documentation — photoboggan

Entry point for developers and AI assistants maintaining or extending photoboggan. Product guide: `../USER_GUIDE.md`; session rules for AI agents: `../../AGENTS.md`.

## Organization

- **Hand-written** (this folder): purpose, flows, contracts, invariants, pitfalls, recipes. Short (≤150 lines), one subject each.
- **Generated** (`generated/`): facts extracted from code (IPC commands, symbols, schema, CSS variables, events, settings, tests, dependencies). Never edit by hand; run `npm run docs:gen`.

## Where to look

| Need | Read |
|---|---|
| Whole application & file layout | `architecture.md`, `code-map.md`, `generated/files.md` |
| Symbols, IPC commands, sections | `generated/symbols-*.md`, `generated/ipc-commands.md`, `generated/sections.md` (search, never load whole) |
| Modify one feature | `modules/<feature>.md` (table below) |
| Cross-cutting constraints & blast radius | `invariants.md`, module's "Invariants", `generated/module-deps.md` |
| Add a command, setting, field, filter, locale… | `recipes.md` |
| Styles, tokens, z-index, themes | `style.md`, `generated/css.md` |
| Settings & defaults | `configuration.md`, `generated/config.md` |
| Tests, build, release, troubleshooting, terms | `testing.md`, `generated/tests.md`, `build-release.md`, `troubleshooting.md`, `glossary.md` |

## Feature modules (`modules/`)

| Module doc | Scope |
|---|---|
| `app-shell.md` | Tauri shell, `AppState`, `config.json`, storage move, `app_log.rs`, i18n, setup wizard, settings search |
| `library-and-database.md` | SQLite WAL catalogue, `db.rs`, incremental sync, scans, crash-leftover detection |
| `main-window.md` | `main.js` startup/settings, `folder-tree.js`, `task-queue.js` (main & background lanes), `titlebar.js` |
| `grid-and-viewer.md` | Virtual grid, selection, sort, `list-view.js`, `fullscreen.js`, `preview-zoom.js`, `drag-drop.js`, `undo.js`, `timeline-scrubber.js` |
| `thumbnails-and-previews.md` | 256-bucket cache, JPEG/RAW/HEIF/video thumbnails & previews, `orientation.rs`, `view_fix` |
| `metadata-read-write.md` | `exif.rs`, `exiftool.rs`, `rights.rs`, `date_edit.rs`, `gear_edit.rs`, sidecar rules, write circuit |
| `keywords.md` | Hierarchical keyword tree (`keywords.rs`), right-panel Keywords & Description tabs |
| `faces.md` | Face regions, persons, Faces review view, RAM hi-res re-cropping, pending writes |
| `face-detection.md` | YuNet / SFace ONNX pipeline, model downloads, shared `onnx_runtime.rs` |
| `semantic.md` | SigLIP 2 content search, always-on toolbar metadata search, keyword suggestions |
| `duplicates.md` | Identical (image-data hash), similar (pHash), name duplicates, background hash precomputation |
| `maps-and-geolocation.md` | MapLibre (`pbmap://`), Map mode, Nominatim place search, GPS erase/restore |
| `private-zones.md` | Local MBTiles zones, circle/polygon drawing, strict offline map |
| `privacy.md` | Privacy sets (path / keyword / date), shield lock, SQL query filtering |
| `albums.md` | Virtual folders, manual albums, nestable smart albums |
| `filters-and-search.md` | Date, shooting, format, author filters, Find RAW, histogram & clippings |
| `photo-operations.md` | Copy, move, delete (strict trash), rename, batch rename, resize, integrity check, Open with |
| `import.md` | SD card / external folder import, OS media watcher, 2-pass scan, RAM previews, post-import tasks |
| `stats.md` | Read-only filterable collection statistics window |
| `updates.md` | Opt-in GitHub release checker, SHA-256 verified downloads (`.msi`, `.deb`, `.AppImage`) |

## Keeping docs current

1. After code changes: `npm run docs:gen`, then `npm run docs:stale`.
2. For each stale doc: inspect `git diff <hash> -- <sources>`, edit only affected sections, then `node scripts/gen-docs.mjs --stamp docs/development/<doc>.md`. Never stamp an unreviewed doc.
3. Reference code by **name** (`fn read_exif` in `exif.rs`), never line numbers. Mark fragile areas `⚠ sensitive:`. Template: `_TEMPLATE.md`.

## Reading order (small context window)

`README.md` → the needed `modules/<feature>.md` → matching rows of `generated/ipc-commands.md` and `generated/module-deps.md` → `generated/sections.md` for large files → the cited source files.
