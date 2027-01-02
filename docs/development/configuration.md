<!-- verified: 1993e20 | sources: src/defaults.jsonc, src/settings-defaults.js, src/i18n.js, src/privacy.js, src/import-settings.js, src/duplicates-settings.js, src/settings-search.js, src/setup-wizard.js, src-tauri/src/main.rs, src-tauri/src/privacy.rs, src-tauri/src/face_detect.rs, src-tauri/tauri.conf.json, src-tauri/tauri.dev.conf.json -->
# Configuration

Where settings live, how defaults work, and how settings reach the backend. Full key/default table: `generated/config.md` (never copy it). Step-by-step: `recipes.md` §2. Shell/storage details: `modules/app-shell.md`.

## Where values live

| Place | What | Lifetime | Written by |
|---|---|---|---|
| **Image files / `.xmp`** | User metadata (rating, keywords, title, faces, GPS, dates, gear, orientation) | Permanent (source of truth) | Metadata writers (`modules/metadata-read-write.md`) |
| **SQLite** `photos_library.db` | Index, keyword tree, albums, persons, zones, presets, import memory, hashes, embeddings | Permanent (partially rebuildable; `architecture.md`) | `db.rs` and feature modules |
| **`config.json`** (`app_config_dir`) | `custom_data_dir`, `thumbnail_cache_size`, `thumbnail_quality`, `window_state`, `open_with_programs`, `privacy_sets` (`AppConfig`) | Permanent | Backend `update_config` (atomic under `CONFIG_LOCK`) |
| **Webview `localStorage`** | All UI preferences (`src/defaults.jsonc`) and transient UI state | Permanent per webview origin | Frontend (`settings-defaults.js`) |
| **Backend statics** | ExifTool path, read priorities, offline flag, face settings, semantic flag, cross-drive check, import watcher config, active privacy sets | **Until exit** (`privacy_sets` also restored from `config.json`) | Setter IPCs resent at startup & on change |

`config.json` holds values needed **before** the webview loads (DB path, initial thumbnail size/quality, window geometry, active privacy sets). Corrupt files are moved to `config.json.invalid-<sec>` (`invariants.md` §8).

## Data locations

- **Data dir** (`AppDataPaths`, default `<app_local_data_dir>/data` or `custom_data_dir`): `photos_library.db` (+ `-wal`/`-shm`), `thumbnails/`, `raw_previews/`, `models/` (`models/semantic/<id>/`), `person_covers/`, `private_maps/`, `logs/`. Relocated via `change_storage_location` (`STORAGE_FILES` / `STORAGE_DIRS`).
- **Config dir** (`app_config_dir`): `config.json`.
- **OS temp dir**: `photoboggan-update/`, `photoboggan-frame-<pid>-<n>.jpg`.
- **Bundled resources** (`tauri.conf.json`): `exiftool/` (`src-tauri/vendor/exiftool/`, not versioned) and `map-style/`. Models/ORT are never bundled.

## `localStorage` rules

- **Defaults**: `src/defaults.jsonc` (**full-line `//` comments only** — both `settings-defaults.js` and Rust `include_str!` strip full-line comments before `JSON.parse`). Read via `readBool`, `readChoice`, `readNumber`, `readStored`, `isOffline()`; write via `writeStored`. Never hard-code setting defaults (`AGENTS.md` §5.G).
- **UI-state keys without a default** (absence is meaningful; see `generated/config.md`): panel widths (`exifPanelWidth`, `sidebarWidth`), navigation/UI state (`lastFolderFilter`, `keywordFilterMode`, `sidePanelTab`, `keywordsAutoApplyAsked`, `albumsExpanded`, `albumsCollapsed`, `foldersCollapsed`, `personsCollapsed`, `filtersCollapsed`, `personsTileSize`, `personsSort`, `facesViewStatuses`, `facesViewOrigins`, `duplicateGroupSort`, `metadataOrderKind`, `<kind>FormatOrder`, `exiftoolPath`, `openWith*`, `rawSearch`, `privacySets`, `privacyActive`, `updateInfo`, `lastUpdateCheck`, `ignoredUpdateVersion`, `setupWizardDone`).
- `appLanguage` (`i18n.js`) auto-detects `navigator.languages` on first launch; `appFont` uses `app-fonts.js`.

## Settings pushed to the backend

- **Resent at startup and on change**: `set_internet_allowed` (`offlineMode`, `main.js` — `runtime.rs::INTERNET_ALLOWED` starts `false`, see `invariants.md` §7), `set_verify_cross_drive_moves` (`main.js`), `set_metadata_writer` + `set_metadata_read_order` (`metadata-settings.js` / `order-list.js`), `set_face_reading` + `set_face_settings` (`faces-panel.js`), `set_semantic_enabled` (`semantic-settings.js`), `set_privacy_sets` (`privacy.js`, also saved to `config.json`), `set_import_watcher_config` (`import-settings.js`).
- **Dual-stored in `config.json` + `localStorage`**: `thumbnailCacheSize` (512/768/1024) and `thumbnailQuality` (`normal`/`high`). Both `faceSettings` (`face_detect.rs`) and `thumbnailCacheSize` (`main.rs`) are read from `src/defaults.jsonc` via `include_str!` so first launch agrees on both sides.

## App config files & Settings UI

- **`tauri.conf.json`**: id `com.alexh3o.photoboggan`, window (`visible: false`, `decorations: false`, min 900×500), CSP (`tiles.openfreemap.org` in `connect-src`), asset protocol (`allow: ["**"]`, `requireLiteralLeadingDot: false` for Unix `~/.local`), targets `msi`/`deb`/`appimage`, WiX locales (`en-US`, `fr-FR`, `es-ES`).
- **`tauri.dev.conf.json`** (`npm run tauri:dev`): overrides id to `com.alexh3o.photoboggan.dev` so dev runs get isolated config, catalogue, and WebView storage.
- **Settings modal tabs** (`index.html`, live-searchable via `settings-search.js`; first-launch guided by `setup-wizard.js`):
  - **General** (`main.js`, `update-check.js`): language, setup wizard relaunch, startup view, Internet (offline mode, updates), library folders.
  - **Storage** (`main.js`, `import-settings.js`): storage location, cross-drive move verification, thumbnail cache (max resolution, quality, fullscreen preload, orphan purge), import watcher & devices.
  - **Applications** (`photo-actions.js`): Open with programs per file type.
  - **Metadata** (`metadata-settings.js`, `marking-settings.js`, `metadata-writes.js`): ExifTool, labels & keyword filter children, pending changes auto-apply, XMP sidecar options, reading priority per kind.
  - **Maps** (`maps-settings.js`, `location-panel.js`, `private-zones-modal.js`): show map, default zoom, map style refresh/reset, offline/private zones.
  - **Faces** (`faces-panel.js`, `faces-grid.js`): read/detect toggles, models, detection/recognition thresholds, blurry-face RAM re-crop, person cleanup.
  - **Search** (`raw-settings.js`, `duplicates-settings.js`, `semantic-settings.js`): RAW search, Duplicates (hash coverage, precomputation, speed, synergies, auto-hash), Content search (model, analysis, search, exclusions, storage).
  - **Misc** (`privacy.js`, `slideshow.js`, `albums-panel.js`): private photos, slideshow, smart album warning.
  - *(Theme, font, text size, colours, grid layout, badges, marking bar location, Info map widget, and histogram live in **Display**, not Settings.)*

## Invariants

- ⚠ sensitive: any new backend static setting not resent at startup silently reverts on restart.
- ⚠ sensitive: `defaults.jsonc` rejects inline comments; missing/mistyped `faceSettings` keys panic at Rust startup (`tests/face_detect.rs` guards this).
- ⚠ sensitive: keep `AppConfig` fields `#[serde(default)]` / `Option` for backward compatibility.
