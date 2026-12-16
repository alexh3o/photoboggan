<!-- verified: 688d412 | sources: src/, src-tauri/src/, scripts/, .github/workflows/, src-tauri/Cargo.toml, package.json, vite.config.js -->

# Code map

Where things are and how the big files are organized. Sizes and the leading comment of every file: `generated/files.md`. Boxed sections with line ranges: `generated/sections.md`. Functions: `generated/symbols-js.md`, `generated/symbols-rust.md` (search them, do not load them whole).

## Repository tree

| Folder                           | Content                                                                                                                                                                                                                                                                       |
| -------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `/`                              | `index.html` (whole DOM: title bar, toolbar, panels, every modal), `package.json` (scripts: `tauri`, `docs:gen`, `docs:stale`, `fetch-exiftool`…), `vite.config.js`, `AGENTS.md` (rules for AI agents), `TODO.md` (backlog, owned by the user)                                |
| `src/`                           | Frontend: one ES module per feature, CSS files, `defaults.jsonc`, `locales/en.json` + `fr.json`                                                                                                                                                                               |
| `src-tauri/`                     | Tauri app: `Cargo.toml`, `tauri.conf.json` (+ `tauri.dev.conf.json` for `npm run tauri:dev`), `capabilities/default.json` (window permissions), model manifests `face_models.json` / `semantic_models.json` (embedded with `include_str!`), `wix/*.wxl` (MSI texts), `icons/` |
| `src-tauri/src/`                 | Backend: one module per feature, declared in `main.rs`                                                                                                                                                                                                                        |
| `src-tauri/src/tests/`           | One test file per module (`#[path]` include), `fixtures/` (incl. `semantic_reference.json`)                                                                                                                                                                                   |
| `src-tauri/resources/map-style/` | Bundled map style, sprites and fonts (fetched by `scripts/fetch-map-style.mjs`)                                                                                                                                                                                               |
| `src-tauri/vendor/exiftool/`     | Bundled ExifTool, **not versioned** (only `README.txt`): `npm run fetch-exiftool`                                                                                                                                                                                             |
| `scripts/`                       | Helpers: `fetch-exiftool.mjs`, `fetch-map-style.mjs`, `prepare-face-models.mjs`, `prepare-semantic-models.mjs` (release assets), `tauri-wrapper.mjs` + `merge-msi.ps1` (multi-language MSI merge), `gen-docs.mjs` (this documentation) |
| `.github/workflows/`             | `tests.yml` (cargo test on push / PR), `release.yml` (build and publish), `static.yml` (deploy `webpage/` to GitHub Pages)                                                                                                                                                      |
| `docs/`                          | `USER_GUIDE.md`, `development/` (this documentation)                                                                                                                                                                                                                          |

## Entry points

- **Backend**: `src-tauri/src/main.rs`, `fn main`: plugins, `.setup` (paths, database, config, window, `AppState`), `.on_window_event` (window geometry), `generate_handler!` (every IPC command, grouped by module). A command missing from `generate_handler!` compiles but fails at `invoke` time.
- **Frontend**: `index.html` loads `src/main.js`, which imports every feature module, calls their `init…` functions with the services they need, and runs the startup sequence (section "DEMARRAGE": panels, startup folder, library sync, settings sent to the backend).

## Files by block

Backend (`src-tauri/src/`) and frontend (`src/`) files, grouped by the module doc that describes them (`modules/<doc>.md`, list in `_PROGRESS.md`).

| Block (doc)                                       | Backend                                                                                                  | Frontend                                                                                                                                                                      |
| ------------------------------------------------- | -------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| App shell (`app-shell`)                           | `main.rs` (AppState, `config.json`, storage location, window)                                            | `i18n.js`, `settings-defaults.js`, `defaults.jsonc`, `app-fonts.js`, `guide.js`, `setup-wizard.js`, `locales/`                                                                                   |
| Library & database (`library-and-database`)       | `db.rs`, `library_sync.rs`, scan commands of `main.rs`                                                   | —                                                                                                                                                                             |
| Main window: navigation & tasks (`main-window`)   | —                                                                                                        | `main.js`: loading, settings modal, sync, startup; `folder-tree.js`: folder tree, counts, empty folders, quick search, sticky rows; `task-queue.js` (sequential main lane + parallel content-analysis lane, toasts, tasks modal, pause/resume); `sidebar-search.js` (search field of the Folders / Albums / People titles); `titlebar.js` (window display, title bar, immersive mode); `sticky-folders.js` (pure: which tree rows stay pinned) |
| Grid & viewer (`grid-and-viewer`)                 | `get_file_dates` in `main.rs`                                                                            | `main.js`: virtual grid, selection, sort, marking; `undo.js` / `undo.css` (session undo stacks, unified undo toasts, `#undo-modal` history `Ctrl+U`); `list-view.js` / `list-view.css` (virtualized sortable List panel); `fullscreen.js` (fullscreen viewer, off-screen decoding, preloading, info overlay, marking bar); `preview-zoom.js` (preview zoom/pan, compare mode, sub-selection, instant zoom); `drag-drop.js` (grid drag-scroll with inertia, photo drag-and-drop to folder tree, manual albums and map); `slideshow.js`, `toolbar-a11y.js`, `file-dates.js` (Info tab: file dates tooltip on "Date taken"), `orientation.js` (pure: orientation matrices of the lossless rotation), `file-kinds.js` (pure: `isRawPath`, `isVideoPath`)                                                                    |
| Thumbnails & previews (`thumbnails-and-previews`) | `thumbnails.rs`, `heif.rs`, `video.rs`, `orientation.rs`, cache commands of `main.rs`                    | —                                                                                                                                                                             |
| Metadata (`metadata-read-write`)                  | `exif.rs`, `exiftool.rs`, `rights.rs` (author and rights: presets, on-demand fields, author list), `date_edit.rs` (date/timezone editing) | `metadata-writes.js`, `metadata-settings.js`, `marking-settings.js`, `order-list.js`, `info-author.js` (Info tab "Author" section), `rights-presets.js`, `author-rights.css`, `date-edit.js`, `date-edit-engine.js`, `date-edit.css` |
| Keywords (`keywords`)                             | `keywords.rs`                                                                                            | `keywords-panel.js`, `description-panel.js`                                                                                                                                   |
| Faces (`faces`, `face-detection`)                 | `faces.rs`; `face_detect.rs`, `face_recognize.rs`, `face_models.rs`, `model_files.rs`, `onnx_runtime.rs` | `faces-panel.js`, `faces-grid.js`, `persons-view.js`                                                                                                                          |
| Semantic search (`semantic`)                      | `semantic.rs`, `semantic_search.rs`, `semantic_keywords.rs`, `semantic_models.rs`                        | `semantic*.js` (incl. `semantic-results.js` for the results mode), `task-queue.js` (`pumpSemanticQueue`)                                                                      |
| Duplicates (`duplicates`)                         | `duplicates.rs`, `similar.rs`, `phash.rs`                                                                | `duplicates.js`, `duplicate-names.js`, `duplicates-modal.js`, `duplicates-view.js`                                                                                            |
| Maps & geolocation (`maps-and-geolocation`)       | `geolocation.rs`, `place_search.rs`                                                                      | `map-view.js`, `map-mode.js`, `map-config.js`, `map-tile-protocol.js`, `maps-settings.js`, `location-panel.js`, `geo-tools.js`, `place-search.js`                             |
| Private zones & offline maps (`private-zones`)    | `private_maps.rs`                                                                                        | `private-zones.js`, `private-zones-modal.js`, `zone-drawing.js`                                                                                                               |
| Private photos (`privacy`)                        | `privacy.rs`                                                                                             | `privacy.js`, `privacy.css`                                                                                                                   |
| Albums (`albums`)                                 | `albums.rs`                                                                                              | `albums-panel.js`                                                                                                                                                             |
| Filters (`filters-and-search`)                    | —                                                                                                        | `date-filter.js` (date filter field, calendar and date-key helpers), `shooting-filters.js`, `format-filters.js` (also the extension lists), `author-filters.js`, `filter-suggest.js`, `filter-tags.js`, `find-raw.js`, `find-raw-mode.js`, `raw-settings.js`, `histogram.js` |
| Photo operations (`photo-operations`)             | `resize.rs`, `integrity.rs`, `batch_rename.rs`, file commands of `main.rs`                               | `photo-actions.js`, `destination-picker.js` / `destination-picker.css` (shared with Import), `batch-rename.js`, `batch-rename-engine.js` (pure recipe engine), `batch-rename.css` |
| SD / folder import (`import`)                     | `import.rs`, `import_platform.rs`                                                                        | `import-view.js`, `import-settings.js`, `import-view.css`, `destination-picker.js` / `destination-picker.css`                                                                 |
| Updates (`updates`)                               | `update_check.rs`                                                                                        | `update-check.js`                                                                                                                                                             |
| Styles (`style.md`)                               | —                                                                                                        | `styles.css` + one CSS file per feature                                                                                                                                       |
| Tests (`testing.md`)                              | `test_support.rs`, `tests/`                                                                              | (none)                                                                                                                                                                        |

## Inside the large files

**`src/main.js`** (~7,300 lines). One file, organized in sections opened by a `// ====` banner with an uppercase title (exact line ranges in `generated/sections.md`). In order:

- Call of `initTitleBar` (`titlebar.js`: window display, title bar, immersive mode), hover dimming, format helpers (`markFormatPlaceholder`, `needsGeneratedPreview`; `isRawPath` / `isVideoPath` are in `file-kinds.js`).
- "SYNCHRONISATION « PARESSEUSE » AVEC LE DISQUE" (`checkPhotoMissing` → `remove_missing_photos`).
- "CHARGEMENT PHOTOS & DOSSIERS" (`loadedPhotos`, `get_photos_paginated`), smart-album filter state.
- "ARBORESCENCE & FILTRES" (folder tree), "VIEW SNAPSHOTS & RESULTS NAVIGATION".
- "VIRTUAL SCROLLING" — ⚠ sensitive: pixel-exact layout (AGENTS.md §5.A).
- "NAVIGATION (GRID & FULLSCREEN)", "SELECTION MULTIPLE", "LOSSLESS ROTATION", shortcuts memo.
- "MODALE PARAMÈTRES" (+ folder management, About, Guide), "BOUTONS VUES & SIDEBAR", sidebar resizing.
- "TRI DES MINIATURES" (sort; also the settings controls such as thumbnail quality live around here), "MARQUAGE".
- Task queue (`task-queue.js`, wired via `initTaskQueue` in `main.js`) — ⚠ sensitive: every long feature depends on it.
- Duplicate results mode (`duplicates-view.js`, wired via `initDuplicatesView` in `main.js`), preview zoom, compare mode & instant zoom (`preview-zoom.js`, wired via `initPreviewZoom` in `main.js`).
- Grid drag-scroll and photo drag-and-drop (`drag-drop.js`, wired via `initDragDrop` in `main.js`), "FILE AND FOLDER OPERATIONS" (`photoMoveRunning`, `deleteFolderToTrash`, `renamePhotoOnDisk`, `renameFolderOnDisk`, `applyMovedPhotos`), then the date / location / content-analysis filters.
- "MENU CONTEXTUEL DES MINIATURES" (also `removePhotosFromLibrary` and the `init…` calls of most feature modules), "CONTENT SEARCH RESULTS (semantic-results.js)", "FIND THE RAW (find-raw-mode.js)".
- "SYNCHRONISATION AVEC LES MODIFICATIONS EXTERNES" (`syncLibraryWithDisk`, on startup and window focus), "DEMARRAGE", "EMPLACEMENT DES DONNÉES ET DU CACHE".
  Module-level mutable state (`loadedPhotos`, `photos`, `selectedIndices`…) is shared by all sections: a change in one section can break another.

**`src-tauri/src/main.rs`** (~2800 lines): `AppState` and `AppDataPaths`; `config.json` load/save; thumbnail cache naming (`thumbnail_cache_file`, `cache_files`) and cache commands; folder commands; photo listing (`get_photos_paginated`…); marking and rotation; rename / delete / move / copy (with sidecars) and clipboard; "Open with"; write-recovery reporting; `fn main`; storage location change.

**`src-tauri/src/scan.rs`** (~390 lines): scans (`run_scan`, `scan_folder`, `rescan_folder`, `rescan_all_folders`), cancel flags (`scan_cancel_flag` / `release_scan_cancel_flag` / `running_tasks`, re-exported from `main.rs` and shared by every module's tasks), and integrity / duplicate entry commands (`integrity_scan`, `find_duplicates`, `list_duplicate_candidates`, `find_similar_images`).

**`src-tauri/src/exif.rs`** (~3200 lines): reading (`read_exif`, `read_marking`, priorities `set_read_priority`, keyword hierarchy parsing), XMP text editing helpers (`update_xmp_*`), JPEG segment rewriting (XMP, IPTC, comment), sidecar targeting (`sidecar_target`, `read_sidecar`, `sidecar_candidates`), write entry points (`write_metadata`, `write_xmp_metadata`, `write_xmp_orientation`), atomic file replacement (`write_file_atomically`), "show all metadata" (`read_metadata_details`).

**`src-tauri/src/faces.rs`** (~1900 lines), sections opened by `// ----` banners: settings, database, UI commands, faces view, writing to files, grouping unknown faces, person management, merge and cleanup, hand-drawn regions.

**`src/photo-actions.js`** (~2200 lines): context menus, info and confirmation modals, copy / move / delete / rename, resize dialog, "Open with", integrity report. **`src/faces-panel.js`** (~1700) and **`src/keywords-panel.js`** (~1250): see their module docs.

## Not source: do not edit by hand

- `docs/development/generated/` — regenerate with `npm run docs:gen`.
- `src-tauri/vendor/exiftool/` — downloaded, pinned version and SHA-256 in `scripts/fetch-exiftool.mjs`.
- `src-tauri/resources/map-style/` — fetched by `scripts/fetch-map-style.mjs`.
- `src-tauri/gen/` — generated by Tauri (capability schemas), not versioned.
- `src-tauri/Cargo.lock`, `package-lock.json` — managed by cargo / npm.
- `src-tauri/src/tests/fixtures/semantic_reference.json` — reference output of the SigLIP 2 model, used by ignored tests.
- `dist/` (Vite output) and `src-tauri/target/` — build outputs.
- `dev_tools/` — the author's working notes, not versioned; not documentation for the code.
