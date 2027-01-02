<!-- verified: 1993e20 | sources: src-tauri/src/main.rs, src/defaults.jsonc, src/i18n.js, src-tauri/src/exif.rs, src-tauri/src/exiftool.rs, src-tauri/src/db.rs, src/settings-defaults.js, src/main.js, src/task-queue.js, src/format-filters.js, src-tauri/src/library_sync.rs, src-tauri/capabilities/default.json -->
# Maintenance recipes

Checklists for common changes, each citing a **traced example** to copy. Rules behind them: `invariants.md`.

## 1. Add an IPC command

Example: `set_thumbnail_quality` (`main.rs`) ← `main.js` (`thumbnail-quality-select`).

1. Add `#[tauri::command(async)]` (or `async fn`) returning `Result<T, String>` (`T: Serialize`) in the owning Rust module; wrap disk/decode/DB loops in `tokio::task::spawn_blocking` (see `generate_thumbnail`).
2. Register in `generate_handler![…]` (`main.rs`). Missing registration compiles but fails at `invoke`.
3. Call from JS as `invoke('my_command', { camelCaseArg })` (`snake_case` → `camelCase`). Return stable error codes (`"internet_disabled"`) and translate in JS.
4. Test the inner Rust function in `src-tauri/src/tests/<module>.rs` (AGENTS.md §5.H), then run `npm run docs:gen`.
- Traps: plain `#[tauri::command] fn` blocks the main thread — keep trivial (e.g. `cancel_scan`, `set_internet_allowed`). New Tauri core/plugin JS APIs require a permission in `capabilities/default.json` (app commands do not).

## 2. Add a remembered setting

Examples: `keywordsAutoApply` (UI only), `thumbnailQuality` (UI + backend + `config.json`), `offlineMode` (pushed to backend static).

1. Add key + default + full-line `//` comment in `src/defaults.jsonc` (inline comments break both JS & Rust parsers).
2. Read via `readBool` / `readChoice` / `readNumber` (`settings-defaults.js`); write via `writeStored`; never hard-code defaults.
3. Add control in `index.html` (`#settings-modal` or `#display-modal`), wire in owning module, add locale keys (recipe 7).
4. Needed in backend? Add a setter IPC and call it **at startup and on change** (statics reset at launch). Needed **before UI loads**? Also persist in `AppConfig` (`config.json`, `#[serde(default)]`). Shared Rust/JS defaults: `faceSettings` / `thumbnailCacheSize` in `defaults.jsonc`.

## 3. Add a metadata field to write

Example: `MetadataUpdate.title`. Read `invariants.md` §1–2 first.

1. Add field to `KeywordWriteItem` (`keywords.rs`), `MetadataUpdate` + `adds_values` (`exif.rs`), or a dedicated editor module (`date_edit.rs` / `gear_edit.rs`).
2. Write args in `exiftool.rs::metadata_args`; read sources & priority in `exif.rs` (`*_SOURCE_IDS`, `*_PRIORITY`, `set_read_priority`, `read_exif`); DB column if displayed/filtered (recipe 5).
3. Extend read-back verification (`*_mismatch`) so unwritten values fail loudly.
4. Wire frontend through `metadata-writes.js` (`registerEditor` / `applyPending`) or dedicated modal + `undo.js`.
5. Add fast tests in `tests/exif.rs` and `#[ignore]` ExifTool integration tests in `tests/exiftool.rs`.

## 4. Add a file format

Search `"cr2"` to catch all lists:

1. Backend: `SUPPORTED_EXTENSIONS` (`library_sync.rs`), `VIDEO_EXTENSIONS` (`video.rs`), or single RAW list `thumbnails::RAW_EXTENSIONS`.
2. Frontend: `RAW_EXTENSIONS` / `HEIF_EXTENSIONS` / `VIDEO_EXTENSIONS` / `RASTER_EXTENSIONS` (`format-filters.js`; used by `file-kinds.js`).
3. Rendering: `thumbnails::render_thumbnail` (or return `Err` for webview fallback `save_thumbnail_cache`); route webview-unsupported formats to `get_raw_preview_path`.
4. Check `exiftool::target_of`, `duplicates::layout_of` (bump `LAYOUT_VERSION` if changed), `integrity.rs`, `resize.rs`.
5. Verify `supported_extensions_ignore_case_and_sidecars` and `raw_extensions_match_the_frontend`; update `docs/USER_GUIDE.md`.

## 5. Add a database column or table

Example: `photos.flash`.

1. Column: append `add_column(&conn, "photos", "col TYPE")` in `db::init_core` (never drop/rename). Table: `CREATE TABLE IF NOT EXISTS` in module's `init_schema`, called from `init_catalog` (`main.rs`).
2. Update `Photo`, `PHOTO_COLUMNS`, `photo_from_row` (matching order!), `library_sync::read_photo` and `store_read_batch`.
3. If filterable: `PhotoPrefilter` + SQL in `db.rs` and JS filter (recipe 6). Note rescan need for existing catalogues.
4. Add `tests/db.rs` test; run `npm run docs:gen`.

## 6. Add a filter

Example: flash (`shooting-filters.js`). Add UI + `capture()`/restore (used by smart albums in `main.js`) + `matches…State(photo)` in `applyPhotoFilters`, plus matching SQL in `PhotoPrefilter` (`db.rs`). Reuse `filter-tags.js` and `filter-suggest.js`.

## 7. Add a translation key, modal, panel, or button

1. **Text**: add English key in `src/locales/en.json` (source of truth) **and** translations in the other locales (`fr.json`, `es.json`…) unless the user asks to skip them (`AGENTS.md` §5.F). Use `data-i18n*` in HTML; `t()`, `tp()` (`Key` = one, `Key|other`…), `labelWithColon()`, `formatBytes()` / `formatMegabytes()` in JS; rebuild dynamic text on `onLanguageChange`.
2. **UI**: DOM in `index.html`, rem styles in feature CSS (`style.md`), `init…` wired in `main.js`. Reuse `createModal`/`confirmDialog`/`promptDialog` (`photo-actions.js`), `choiceDialog`/`keepFocusInModal` (`metadata-writes.js`). Run `npm run docs:gen` to check `generated/config.md` for missing/unknown keys.

## 8. Add a long task to the queue

Example: `checkFolderIntegrity` (`task-queue.js` → `scan.rs::integrity_scan`).

1. Enqueue via `enqueueScanTask({ kind, path, command, args, labelKey, labelParams, onResult, dedupeKey })` (`task-queue.js`, injected as `enqueueTask`). Update `familyOf` if needed; use `kind: 'semantic'` / `'hash-precompute'` only for the shared background lane.
2. Backend takes `task_id: String`, obtains `scan_cancel_flag(&task_id)`, runs in `spawn_blocking`, emits `scan-progress` (`ScanProgress`), always calls `release_scan_cancel_flag(&task_id)`, and leaves no half-written files on cancel.

## 9. Add a backend event

Existing events: `scan-progress`, `scan-detail` (prefer reusing with `task_id`), `import-media-changed`, `import-exif-progress`. Emit `#[derive(Clone, Serialize)]` payload via `app.emit`; listen once in the owning frontend module (`task-queue.js` for task events); run `npm run docs:gen`.

## 10. Add a quick search to a sidebar block

Examples: Folders (`folder-tree.js`), Albums (`albums-panel.js`), People (`faces-panel.js`). Add `.sidebar-search` (`<name>-search`, `-input`, `-clear`) and `.sidebar-block-tool` (`<name>-search-open`) inside `.sidebar-block-header` before right-hand buttons (`<name>-toggle` on title). Call `initSidebarSearch({ name, onChange(query, previous) })`; filter keeping matching items + ancestors without mutating persisted fold state; restore view when `query === '' && previous !== ''`.

## 11. Add a language

Traced example: `fr` and `es` in `src/i18n.js`. Rule: `en.json` is the source of truth; agents update all existing locales by default unless asked otherwise (`AGENTS.md` §5.F).

1. Copy `src/locales/en.json` → `src/locales/<code>.json` (BCP-47 tag); translate values only (keep English keys and `{placeholders}`).
2. Import and register in `LANGUAGES` (`src/i18n.js`) with `label`, `messages`, `colon` (`':'`, `'\u00a0:'`, `'：'`). Both Settings (`main.js` `#language-select`) and `setup-wizard.js` populate automatically from `LANGUAGES`.
3. Update the comment on `appLanguage` in `src/defaults.jsonc`.
4. Plurals: `tp()` uses `Intl.PluralRules(code)` → `Key|<category>` → `Key|other` → `Key` (`one`).
5. Optional Windows installer: add `src-tauri/wix/<culture>.wxl` and register in `bundle.windows.wix.language` (`tauri.conf.json`). `tauri-wrapper.mjs` + `merge-msi.ps1` merge all cultures into one multi-language `.msi` (`build-release.md`).
6. Run `npm run docs:gen` and verify `generated/config.md` (0 missing/unknown/invalid), then visually check Settings, Guide and modals. `docs/` stays in English.
- **Current limits**: bundled fonts cover `latin` + `latin-ext` only (other scripts fall back to `SYSTEM_STACK`); RTL is unsupported (physical CSS + virtual grid not mirrored); `normalizeSearch` strips all NFD combining marks (needs adaptation for Japanese/Indic); `Intl.Collator(undefined, …)` in `main.js`, `list-view.js`, `duplicates.js`, `keywords-panel.js` uses OS locale; `docs:gen` compares plural keys by base key only.

## 12. Adjust or add a UI-tunable score threshold

- **Frontend-only (post-ranking)** (e.g. `semanticRelevance` in `defaults.jsonc` / `semantic-results.js` / `#semantic-relevance`): keep `defaults.jsonc` comment, `readNumber(key, min, max)`, `<input min/max/step>`, predicate (`matchesSemanticCut`), and backend `MAX_RESULTS` aligned; filter locally on rAF with zero IPC.
- **Backend-evaluated (shared defaults)** (e.g. `faceSettings` in `defaults.jsonc` / `face_detect.rs` / `THRESHOLD_INPUTS` in `faces-panel.js`): update `defaults.jsonc`, `FaceSettings` bounds, `THRESHOLD_INPUTS` + HTML `<input>`, startup/change push (`set_face_settings` + `apply_face_thresholds`), and `default_face_settings_come_from_the_shared_file_and_are_in_range` (`tests/face_detect.rs`). Hard-coded thresholds (`semantic_keywords.rs`, `duplicates.md`) update their module doc alongside the constant.
