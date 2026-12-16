<!-- verified: 38c4f42 | sources: src-tauri/src/main.rs, src/defaults.jsonc, src/i18n.js, src-tauri/src/exif.rs, src-tauri/src/exiftool.rs, src-tauri/src/db.rs, src/settings-defaults.js, src/main.js, src/task-queue.js, src/format-filters.js, src-tauri/src/library_sync.rs, src-tauri/capabilities/default.json -->

# Maintenance recipes

Ordered checklists for the most common changes. Each recipe names a **traced example** (an existing feature built that way: read it first and copy its shape), the files to touch with the name to search, the test to add and the traps. Rules behind them: `invariants.md`.

## 1. Add an IPC command

Example: `set_thumbnail_quality` (main.rs) called from `main.js` (search `thumbnail-quality-select`).

1. Write the function with `#[tauri::command(async)]` (or `async fn`) in the module that owns the feature. Return `Result<T, String>`; `T: Serialize`. Injected parameters (`State<'_, AppState>`, `tauri::AppHandle`) are free.
2. Heavy work (disk, decoding, database loops): wrap it in `tokio::task::spawn_blocking`, see `generate_thumbnail`.
3. Register it in `generate_handler![…]` in `fn main` (main.rs), next to its module's other commands. Forgetting this compiles fine and fails only at `invoke` time.
4. Call it from JS: `invoke('my_command', { camelCaseArg })`. Rust `snake_case` arguments are passed in camelCase (`max_side` → `maxSide`).
5. Errors meant for the user: return a stable code (`"internet_disabled"`, `"invalid_name"`) and translate it in JS (e.g. `update-check.js` maps `internet_disabled` to a message). Raw French/English strings reach the user as-is.
6. Test the inner function (not the command) in `src-tauri/src/tests/<module>.rs`; IPC is not tested (AGENTS.md §5.H).
7. Run `npm run docs:gen`: the command appears in `generated/ipc-commands.md`.
- Trap: plain `#[tauri::command] fn` runs on the main thread and freezes the window while it works (listed as "main thread" in `generated/ipc-commands.md`). Several old commands (`get_folders`, `cancel_scan`, `set_internet_allowed`) are deliberately trivial.
- Trap: app commands need no entry in `capabilities/default.json` (it only lists core and plugin permissions); a new **core / plugin** API used from JS (window, dialog, opener…) does (e.g. `core:window:allow-destroy` for closing).

## 2. Add a remembered setting

Examples: `keywordsAutoApply` (frontend only, `metadata-writes.js`), `thumbnailQuality` (frontend + backend + `config.json`), `offlineMode` (frontend, pushed to the backend at startup).

1. `src/defaults.jsonc`: add the key (= localStorage key) with its default, possible values in a **full-line** comment above it (inline comments break both parsers).
2. Read it with `readBool` / `readChoice(key, allowed)` / `readNumber(key, min, max)` from `settings-defaults.js`; never hard-code the default.
3. UI control: in `index.html` (Settings modal `#settings-modal`, one `settings-tab-…` per tab), wired in the owning module (or `main.js`, section "MODALE PARAMÈTRES"); save with `writeStored(key, value)` from `settings-defaults.js`.
4. Labels: `data-i18n` keys in `en.json` (recipe 7).
5. Backend needs it? Add a setter command (recipe 1) and call it **at startup and on change** (see `offlineMode` → `set_internet_allowed` in main.js). Backend statics reset at every launch.
6. Backend needs it **before the UI loads** (e.g. thumbnail quality for the first thumbnails)? Store it also in `config.json`: field in `AppConfig` (`#[serde(default)]`), read in `.setup`, written by the setter with `load_config` + `save_config` (see `set_thumbnail_quality`).
7. Face detection settings are the exception: section `faceSettings` of `defaults.jsonc`, also read by Rust (`face_detect.rs`, `include_str!`).
- Trap: `npm run docs:gen` lists it in `generated/config.md`; a key absent from `defaults.jsonc` reads as `undefined`.

## 3. Add a metadata field to write

Example: **title** (`MetadataUpdate.title`). Read `invariants.md` §1–2 first.

1. Data path: `KeywordWriteItem` (keywords.rs) → `MetadataUpdate` (exif.rs) → `exiftool::write_to`. Add the field to both structs and to `MetadataUpdate::adds_values` (it decides whether a missing sidecar is created).
2. **ExifTool writer** (exiftool.rs): `metadata_args` (title: `XMP-dc:Title` lang-alt, `XMP-acdsee:Caption`, JPEG `IPTC:ObjectName` 64 bytes, `EXIF:XPTitle`). Update the doc comment of `exiftool::write_to`.
3. **Reading**: sources and priority (`TITLE_SOURCE_IDS`, `TITLE_PRIORITY`, `set_read_priority`) and `read_exif`; a new catalogue column if it is shown or filtered (recipe 5).
4. **Verification after write**: extend `text_mismatch` (or add a `*_mismatch`) so a value the file did not keep is a failure.
5. **Frontend**: pending value in the editor (`description-panel.js` for title), sent through `applyPending` / `apply_metadata_changes` (`metadata-writes.js`). Never write outside that circuit.
6. **Tests**: ExifTool integration tests in `tests/exiftool.rs` with `#[ignore = "intégration : lance ExifTool"]` (run with `--test-threads=1`), and fast parsing/helper tests in `tests/exif.rs`.
- Trap: forgetting to add the field to both `metadata_args` and `read_exif` verification causes writes to fail with a mismatch; AGENTS.md §5.C requires both.

## 4. Add a file format

Lists to update (search the extension `"cr2"` to find them all, there is no single list):

1. Backend catalogue: `SUPPORTED_EXTENSIONS` (library_sync.rs) for standard formats; videos: `VIDEO_EXTENSIONS` (video.rs, also used by duplicates.rs).
2. RAW: the single backend list `thumbnails::RAW_EXTENSIONS` (`is_raw_extension`, `is_raw_path`), used by the catalogue, previews, faces, resize and content search.
3. Frontend: `RAW_EXTENSIONS` / `HEIF_EXTENSIONS` / `VIDEO_EXTENSIONS` / `RASTER_EXTENSIONS` (format-filters.js), used by `isRawPath` / `isVideoPath` (file-kinds.js).
4. Thumbnail: `thumbnails::render_thumbnail` must decode it, or return an error so the webview fallback (`save_thumbnail_cache`) is used. Full screen: if the webview cannot show it, route it through `get_raw_preview_path`.
5. Metadata target: `exiftool::target_of` decides in-file vs sidecar; a new non-JPEG / non-HEIC format defaults to a sidecar.
6. Duplicates: decide which bytes `duplicates::layout_of` hashes; changing it requires `LAYOUT_VERSION` + 1.
7. Integrity check (`integrity.rs`) and resize (`resize.rs`): check what they do with the extension.
8. Tests `supported_extensions_ignore_case_and_sidecars` (library_sync) and `raw_extensions_match_the_frontend` (thumbnails: backend and frontend RAW lists must be equal); the user-facing list of formats is `docs/USER_GUIDE.md`.

## 5. Add a database column or table

Example: column `flash` of `photos`.

1. Column: `add_column(&conn, "photos", "flash INTEGER")` at the end of the list in `db::init_core` (db.rs), with a comment. Never `ALTER` another way, never drop or rename.
2. Table: `CREATE TABLE IF NOT EXISTS` in the owning module's `init_schema`, called from `init_catalog` in `main.rs` (see `duplicates::init_schema`). Empty until the feature is used (AGENTS.md "zero cost at rest").
3. `Photo` struct (db.rs, `#[serde(default)]` if optional), `PHOTO_COLUMNS` and `photo_from_row` (same order!), the single-pass upsert in `library_sync::store_read_batch`, the read `library_sync::read_photo`.
4. Filterable? `PhotoPrefilter` and its SQL in db.rs (see `filter.flash`), plus the JS side (recipe 6).
5. Existing photos need a rescan to fill it: say so in the release notes / UI.
6. Test in `tests/db.rs` with `test_support` (temporary catalogue); `npm run docs:gen` updates `generated/db-schema.md`.
- Trap: `PHOTO_COLUMNS` order and `photo_from_row` indices must match; a shift silently mixes fields.

## 6. Add a filter

Example: flash filter (`shooting-filters.js`).

1. UI and state in a filter module: `capture()` / restore of its state (smart albums save it: `main.js`, section "ALBUMS INTELLIGENTS"), `matches…State(photo)` used by `applyPhotoFilters` (main.js).
2. Large catalogues are prefiltered in SQL: `shootingPrefilter` → `PhotoPrefilter` (db.rs). Both sides must give the same result.
3. Filter chips and include / exclude menus: `filter-tags.js`; autocomplete: `filter-suggest.js`.

## 7. Add a translation key, a modal, a panel, a toolbar button

1. Text: English key in `src/locales/en.json` only: the other languages are updated when the user asks for it (AGENTS.md §5.F). HTML: `data-i18n="Key"` (content) or `data-i18n-title` / `-aria-label` / `-placeholder` / `-alt`. JS: `t('Key', {param})`, plurals `tp('Key', count)` with a `Key|other` entry (other plural forms per language: recipe 11), labels with colon `labelWithColon('Key')`. Size formatting: use `formatBytes(bytes)` (disk sizes, binary KiB/MiB/GiB) or `formatMegabytes(bytes)` (download sizes, decimal MB/GB) from `i18n.js`. Text built in JS must be rebuilt on `onLanguageChange`.
2. Modal / panel / button: DOM in `index.html`, styles in the feature's CSS (rem except fine borders, AGENTS.md §5.A; see `style.md`), behaviour in the feature module with an `init…` function called by `main.js`. Reuse `keepFocusInModal` and `choiceDialog` (`metadata-writes.js`) for focus trapping and simple choices.
- Trap: a key missing from a language other than English silently shows English (`t` falls back to `en`, then to the key itself); `npm run docs:gen` lists the missing keys per language.

## 8. Add a long task to the queue

Example: integrity check (`checkFolderIntegrity` in `task-queue.js`, wired by `main.js` → `integrity_scan` in `scan.rs`).

1. JS: `enqueueScanTask({ kind, path, command, args, labelKey, labelParams, onResult, dedupeKey })` (`task-queue.js`). Modules receive it as an injected `enqueueTask` from `main.js`. Add the kind to `familyOf` (`task-queue.js`) if it must not be refused as a duplicate of scans.
2. Rust command takes `task_id: String`; `let cancel = crate::scan_cancel_flag(&task_id);`; work in `spawn_blocking`, checking `cancel` between items; progress with `app.emit("scan-progress", ScanProgress { task_id, percent })`; `crate::release_scan_cancel_flag(&task_id)` at the end, also on error.
3. A stop must leave no half-written output (see `download_face_models`: "cancelled" is not an error, nothing installed).
4. Result handling in `onResult(result, stopped, error, task)`; translate error codes.
- Trap: the main queue runs one task at a time; a task that never resolves blocks every scan.

## 9. Add a backend event

Only `scan-progress` and `scan-detail` exist; prefer reusing them with a `task_id`.

1. Rust: `app.emit("event-name", payload)` with a `#[derive(Clone, serde::Serialize)]` payload (see `ScanDetail`, main.rs).
2. JS: one `listenToBackend('event-name', handler)` (`task-queue.js` next to `scan-detail`, or `main.js` for non-task events); dispatch to modules from there.
3. `npm run docs:gen` lists it in `generated/events.md`.

## 10. Add a quick search to a sidebar block

Examples: Folders (`folder-tree.js`, search `folderSearchQuery`), Albums (`albums-panel.js`, `computeSearchShown`), People (`faces-panel.js`, `visiblePersons`). The field itself is `sidebar-search.js`; the caller only filters.

1. Markup in the block's title row (`.sidebar-block-header`, `index.html`): a hidden `<div id="<name>-search" class="sidebar-search">` holding `<input id="<name>-search-input" class="sidebar-search-input" type="text">` and `<button id="<name>-search-clear" class="sidebar-search-clear">×</button>`, then `<button id="<name>-search-open" class="sidebar-block-tool">` with the magnifier SVG, both **before** any right-hand button (the field grows to the left of the tools). The title button must be `id="<name>-toggle"` (the module clicks it to unfold a collapsed block). Texts through `data-i18n-placeholder`, `-aria-label` and `-title`.
2. Call `initSidebarSearch({ name, onChange(query, previous) })` once at init. `query` is already normalized (`normalizeSearch`, trimmed, `''` = no filter); closing the field empties it, so the end of a search is always `query === '' && previous !== ''`.
3. In `onChange`: store the text in a module variable, redraw, and on the end of the search put the list back (unfold the ancestors of the selected item, scroll the active row into view). Do **not** change the persisted fold state during the search: use a temporary "folded by hand" set, as the folders and albums do.
4. In the render: keep the items whose name contains the text, **with their ancestors** for a tree; show a "No matching …" row when nothing is left. A redraw that does not change the data must not re-request it (`renderFolderTree({ fromCounts: true })`).
5. Locale keys in `en.json`: the placeholder ("Search a folder…") and the tooltip ("Search a folder"), plus the "No matching …" message; `Close the search` is shared.
- Trap: the × and Esc must only close the search (the module stops the Esc event); the tool button stays invisible until the title row is hovered, so check it with the keyboard (Tab) too.

## 11. Add a language

Traced example: the `fr` entry of `LANGUAGES` (`i18n.js`). `es` (`src/locales/es.json`) is the first language added the way a contributor would. Rule behind it: `en.json` is the source, and agents do not update the other languages unless the user asks (AGENTS.md §5.F).

1. File: `src/locales/<code>.json`, copied from `en.json`. Translate the values only: keys stay English, `{name}` placeholders stay as they are (the word order around them is free), `Key|…` entries are plural forms (step 4). The code is a BCP-47 tag (`es`, `pt-BR`, `zh-CN`): it feeds `Intl` and `<html lang>`. Regional variants are separate files. A partial file is legal: missing keys show English.
2. Register it in `src/i18n.js`: `import`, then an entry of `LANGUAGES` with `label` (the language's own name), `messages` and `colon` (what `labelWithColon` puts after a label: `':'` by default, `'\u00a0:'` for French, `'：'` for Chinese and Japanese). The language menu of Settings has no option written in `index.html` (`<select id="language-select">` is empty): a script adds them (⚠ unverified: the filling code in `main.js` was not read and is expected to loop on `LANGUAGES`; after this step, check that the new language appears in the menu, and if it does not, add it where that menu is filled).
3. `src/defaults.jsonc`: add the code to the comment of `appLanguage` (documentation only; a saved code that is not in `LANGUAGES` falls back to the default).
4. Plurals: `tp()` asks `Intl.PluralRules(code)` for the category of the number, then looks for `Key|<category>`, then `Key|other`, then `Key`. So `Key` is the **one** form. List the categories of the language with `new Intl.PluralRules('ru').resolvedOptions().pluralCategories`. English, French, Spanish, German: `Key` + `Key|other`. Russian, Polish: also `Key|few` and `Key|many`. Arabic: also `Key|zero` and `Key|two`. Chinese, Japanese: `Key|other` only.
5. Fonts: check the alphabet against the limits below; embedding a subset follows the 4 steps of `app-fonts.js` (`dev_tools/add_font.md`).
6. Windows installer (optional): `src-tauri/wix/<culture>.wxl` plus an entry in `bundle.windows.wix.language` (`tauri.conf.json`). Each culture adds one `.msi` to the release; `pick_asset` still prefers `_en-US.msi` (`updates.md`). The application itself does not need it.
7. Check: `npm run docs:gen`, then the "Translations" section of `generated/config.md` (keys missing from the language, keys unknown to `en.json`, invalid JSON); then run the application in that language and open Settings, the shortcut guide and the longest modals to spot overflowing texts. `docs:gen` only sees keys written as literals in the code.
8. Files under `docs/` stay in English.

**Limits today**
- **Fonts**: the embedded fonts (Fredoka, Inter, Manrope, Geist, Raleway) only have the `latin` and `latin-ext` subsets. Covered: Spanish, Portuguese, French, German, Polish, Czech, Turkish… Vietnamese is partly covered (U+1EA0–1EF1 are outside the declared `unicode-range`). Greek, Cyrillic, CJK, Arabic, Hebrew, Indic scripts and Thai get their glyphs from the system stack (`SYSTEM_STACK` in `app-fonts.js`): readable, but the font chosen in Settings is ignored and the look depends on the OS. Fix: embed the subsets, or accept the fallback.
- **Right-to-left** (Arabic, Hebrew, Persian): not supported. `applyTranslations` sets `lang` but never `dir`, and the scripts write physical styles (for instance `row.style.paddingLeft` in `keywords-panel.js`). The CSS and the virtual grid of `main.js` were not audited for mirroring (⚠ unverified). A project of its own.
- **Search without accents**: `normalizeSearch` removes every combining mark after NFD decomposition. Right for Latin accents, wrong where marks change the word: Japanese (voiced kana such as が would match か) and Indic scripts. Decision: such languages are not targeted for now; adapt this function before accepting one.
- **Plural coverage**: `docs:gen` compares keys by their base name (`Key|few` counts as `Key`), so a missing plural form is not reported; the lookup silently falls back to `Key|other`, then `Key`.
- **Sorting**: the collators of `duplicates.js` and `keywords-panel.js` are created with `new Intl.Collator(undefined, …)`, i.e. with the default locale of the web view (the OS language), not the application language. For the Latin languages the difference is small; it may matter for others. The note `dev_tools/Evolutions/feat add language locale (OC-GLM53).md` mentions another one in `main.js`, which was not read (⚠ unverified).
- **Not translated**: backend messages that are not stable error codes (recipe 1, step 5), the Windows installer unless step 6 is done, and `docs/`.
- **Bundle**: every locale file is imported statically in `i18n.js`, so each language adds its JSON to the bundle.

## 12. Adjust or add a score threshold tunable in the UI

Two patterns exist depending on whether filtering happens after ranking in the frontend or during evaluation in the backend. Check the existing range and default before editing so UI, validation, and backend stay aligned.

### A. Frontend-only threshold (post-ranking filter)

Traced example: content search relevance slider (`semanticRelevance` in `src/defaults.jsonc`, `src/semantic-results.js`, `#semantic-relevance` in `index.html`).

1. **Default and range comment**: update `src/defaults.jsonc` (full-line comment only; never an inline comment). For `semanticRelevance`, the default is `0.03` and the documented range is `0.005` to `0.08` (`cos >= best - delta`).
2. **Frontend validation**: update the matching `readNumber(key, min, max)` call (for content search: `semanticDelta()` in `src/semantic-results.js`).
3. **Slider control**: keep `min`, `max`, and `step` of the `<input>` in `index.html` (`#semantic-relevance`) aligned with `readNumber` and `defaults.jsonc`.
4. **Filter function**: update the pure predicate (`matchesSemanticCut` in `semantic-results.js`) and any UI text relying on the cut value (`renderSemanticBanner`). Moving the slider should filter locally (`requestAnimationFrame` + `applyPhotoFilters({ keepState: true })`) with no new backend request.
5. **Backend cap**: confirm the backend still returns enough ranked candidates (e.g. `MAX_RESULTS` in `semantic_search.rs`) for the widest allowed threshold; otherwise the cut silently stops at the cap.
- Trap: changing `min`/`max` in `index.html` without updating `readNumber()` causes saved values outside the old bounds to fall back to `DEFAULTS[key]`.

### B. Backend-evaluated threshold (shared defaults)

Traced example: face detection and recognition thresholds (`faceSettings` in `src/defaults.jsonc`, `src-tauri/src/face_detect.rs`, `THRESHOLD_INPUTS` in `src/faces-panel.js`).

1. **Default and range**: update the field and its full-line comment in `defaults.jsonc` under `faceSettings` (parsed by both JS and Rust via `include_str!`; see `configuration.md`).
2. **Rust struct and validation**: update `FaceSettings` in `face_detect.rs` (and any clamping/range checks).
3. **Frontend input wiring**: update `THRESHOLD_INPUTS` in `faces-panel.js` and the matching `<input>` bounds in `index.html`.
4. **Re-apply without rescan (if applicable)**: keep `set_face_settings` sending changes at startup and on edit; if existing rows should be reclassified without re-running ONNX, trigger the reclassification command (`apply_face_thresholds`).
5. **Tests**: run/update `default_face_settings_come_from_the_shared_file_and_are_in_range` (`tests/face_detect.rs`) to guard the shared JSONC parse and bounds.
- Trap: for hard-coded thresholds not exposed in the UI (e.g. `SUGGESTION_THRESHOLD`, `CANDIDATE_QUANTILE`, `TEXT_THRESHOLD` in `semantic_keywords.rs`, or `maxDistance` presets in `duplicates.md`), update their module doc alongside the constant and check related tests.
