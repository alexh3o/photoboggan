<!-- verified: a253fd9 | sources: src/, src-tauri/src/, scripts/, .github/workflows/, src-tauri/Cargo.toml, package.json, vite.config.js -->
# Code map

Where files live and how large files are structured. Exact line counts and leading comments: `generated/files.md`. Boxed sections with line ranges: `generated/sections.md`. Top-level functions: `generated/symbols-js.md`, `generated/symbols-rust.md` (search, never load whole).

## Repository tree

| Folder | Content |
|---|---|
| `/` | `index.html` (full DOM & modals), `package.json`, `vite.config.js`, `AGENTS.md`, `CLAUDE.md`, `TODO.md` |
| `src/` | Frontend ES modules, per-feature CSS, `tokens.css`, `styles.css`, `settings-modal.css`, `defaults.jsonc`, `locales/{en,fr,es}.json` |
| `src-tauri/` | `Cargo.toml`, `tauri.conf.json`, `tauri.dev.conf.json`, `capabilities/default.json`, `face_models.json`, `semantic_models.json`, `wix/{en-US,fr-FR,es-ES}.wxl`, `icons/` |
| `src-tauri/src/` | Backend Rust modules declared in `main.rs`; tests in `tests/` (+ `fixtures/`, `test_support.rs`) |
| `src-tauri/resources/map-style/` | Bundled OpenFreeMap styles, sprites and fonts (`scripts/fetch-map-style.mjs`) |
| `src-tauri/vendor/exiftool/` | Bundled ExifTool (**not versioned**; run `npm run fetch-exiftool`) |
| `scripts/` | `fetch-exiftool.mjs`, `fetch-map-style.mjs`, `prepare-face-models.mjs`, `prepare-semantic-models.mjs`, `tauri-wrapper.mjs` + `merge-msi.ps1`, `gen-docs.mjs` |
| `.github/workflows/` | `tests.yml` (CI tests), `release.yml` (tagged builds), `static.yml` (GitHub Pages) |
| `docs/` | `USER_GUIDE.md`, `FEATURES.md`, `SHORTCUTS.md` / `SHORTCUTS.html`, `development/` |

## Entry points

- **Backend**: `src-tauri/src/main.rs` (`fn main`): plugins, `.setup` (logging, paths, DB, config, window, privacy restore, `AppState`), `.on_window_event`, `generate_handler!`. Unregistered commands compile but fail at `invoke`.
- **Frontend**: `index.html` loads `src/main.js`, which imports stylesheets (`tokens.css` → `styles.css` → `settings-modal.css`) and feature modules, wires `init…` callbacks, and runs startup (`DEMARRAGE`).

## Files by block

Each block maps to `modules/<doc>.md` (index in `README.md`).

| Block | Backend (`src-tauri/src/`) | Frontend (`src/`) |
|---|---|---|
| `app-shell` | `main.rs` (`AppState`, `config.json`, storage move, window), `runtime.rs`, `app_log.rs` | `i18n.js`, `settings-defaults.js`, `defaults.jsonc`, `app-fonts.js`, `guide.js`, `setup-wizard.js`, `settings-search.js`, `color-picker.js`, `tooltip.js`, `locales/` |
| `library-and-database` | `db.rs`, `library_sync.rs`, `scan.rs` | — |
| `main-window` | — | `main.js` (startup, settings, sync), `folder-tree.js`, `task-queue.js`, `sidebar-search.js`, `titlebar.js`, `sticky-folders.js` |
| `grid-and-viewer` | `get_file_dates` in `main.rs` | `main.js` (virtual grid, selection, sort, marking), `list-view.js`, `fullscreen.js`, `preview-zoom.js`, `drag-drop.js`, `undo.js`, `timeline-scrubber.js`, `info-composite.js`, `slideshow.js`, `toolbar-a11y.js`, `file-dates.js`, `orientation.js`, `file-kinds.js` |
| `thumbnails-and-previews` | `thumbnails.rs`, `heif.rs`, `video.rs`, `orientation.rs`, cache commands in `main.rs` | — |
| `metadata-read-write` | `exif.rs`, `exiftool.rs`, `rights.rs`, `date_edit.rs`, `gear_edit.rs` | `metadata-writes.js`, `metadata-settings.js`, `marking-settings.js`, `order-list.js`, `info-author.js`, `rights-presets.js`, `date-edit.js`, `date-edit-engine.js`, `gear-edit.js` |
| `keywords` | `keywords.rs` | `keywords-panel.js`, `description-panel.js` |
| `faces`, `face-detection` | `faces.rs`; `face_detect.rs`, `face_recognize.rs`, `face_models.rs`, `model_files.rs`, `onnx_runtime.rs` | `faces-panel.js`, `faces-grid.js`, `persons-view.js` |
| `semantic` | `semantic.rs`, `semantic_search.rs`, `semantic_keywords.rs`, `semantic_models.rs` | `semantic.js`, `semantic-results.js`, `semantic-settings.js`, `semantic-keywords.js`, `semantic-tagging.js`, `semantic-exclusions.js` |
| `duplicates` | `duplicates.rs`, `similar.rs`, `phash.rs`, `hash_tasks.rs`, `scan.rs` | `duplicates.js`, `duplicate-names.js`, `duplicates-modal.js`, `duplicates-view.js`, `duplicates-settings.js` |
| `maps-and-geolocation` | `geolocation.rs`, `place_search.rs` | `map-view.js`, `map-mode.js`, `map-config.js`, `map-tile-protocol.js`, `map-webgl-alpha.js`, `maps-settings.js`, `location-panel.js`, `geo-tools.js`, `place-search.js` |
| `private-zones` | `private_maps.rs` | `private-zones.js`, `private-zones-modal.js`, `zone-drawing.js` |
| `privacy` | `privacy.rs` | `privacy.js` |
| `albums` | `albums.rs` | `albums-panel.js` |
| `filters-and-search` | — | `date-filter.js`, `shooting-filters.js`, `format-filters.js`, `author-filters.js`, `filter-suggest.js`, `filter-tags.js`, `find-raw.js`, `find-raw-mode.js`, `raw-settings.js`, `histogram.js` |
| `photo-operations` | `resize.rs`, `integrity.rs`, `batch_rename.rs`, file commands in `main.rs` | `photo-actions.js`, `destination-picker.js`, `batch-rename.js`, `batch-rename-engine.js` |
| `import` | `import.rs`, `import_platform.rs` | `import-view.js`, `import-settings.js`, `destination-picker.js` |
| `stats` | `stats.rs` | `stats.js` |
| `updates` | `update_check.rs` | `update-check.js` |
| Styles (`style.md`) | — | `tokens.css`, `styles.css`, `settings-modal.css`, `tooltip.css` + one `.css` per feature |
| Tests (`testing.md`) | `test_support.rs`, `tests/*.rs` | — |

## Inside the large files

Exact line counts and section ranges: `generated/files.md` and `generated/sections.md`.

- **`src/main.js`**: organized by `// ====` uppercase banners (`SYNCHRONISATION « PARESSEUSE »`, `CHARGEMENT PHOTOS & DOSSIERS`, `ARBORESCENCE & FILTRES`, `VIEW SNAPSHOTS`, `VIRTUAL SCROLLING` ⚠ sensitive, `NAVIGATION`, `SELECTION MULTIPLE`, `LOSSLESS ROTATION`, `MODALE PARAMÈTRES`, `BOUTONS VUES & SIDEBAR`, `TRI DES MINIATURES`, `MARQUAGE`, `FILE AND FOLDER OPERATIONS`, `MENU CONTEXTUEL`, `SYNCHRONISATION AVEC LES MODIFICATIONS EXTERNES`, `DEMARRAGE`, `EMPLACEMENT DES DONNÉES`). Shares module-level mutable state (`loadedPhotos`, `photos`, `selectedIndices`).
- **`src-tauri/src/main.rs`**: `AppState` / `AppDataPaths`, `config.json`, cache helpers & commands, folder/photo queries, marking & rotation, rename/delete/move/copy/clipboard, Open with, log helpers (`write_timestamped_log`), `fn main`, storage relocation.
- **`src-tauri/src/exif.rs`**: metadata readers (`read_exif`, `read_marking`, priorities), XMP editing helpers, sidecar targeting (`sidecar_target`, `active_sidecar_kind`, `read_sidecar`, `sidecar_candidates`), write entry points, full inspector (`read_metadata_details`).
- **`src-tauri/src/faces.rs`**: settings, DB helpers, UI commands, faces review view, write pipeline, DBSCAN unknown clustering, person CRUD/merge, manual regions.
- **`src/photo-actions.js`**, **`src/import-view.js`**, **`src/faces-panel.js`**, **`src/list-view.js`**, **`src/keywords-panel.js`**: see their respective module docs.

## Generated / external — do not edit by hand

- `docs/development/generated/` (`npm run docs:gen`), `src-tauri/vendor/exiftool/` (`npm run fetch-exiftool`), `src-tauri/resources/map-style/` (`scripts/fetch-map-style.mjs`), `src-tauri/gen/`, `Cargo.lock`, `package-lock.json`, `src-tauri/src/tests/fixtures/semantic_reference.json`, `dist/`, `src-tauri/target/`, `dev_tools/` (author's unversioned notes).
