<!-- verified: a253fd9 | sources: src-tauri/src/main.rs, src-tauri/src/db.rs, src/main.js, src/task-queue.js, src-tauri/tauri.conf.json, index.html, src-tauri/src/runtime.rs, src/metadata-writes.js, src-tauri/src/scan.rs, src-tauri/src/import.rs -->
# Architecture

## Purpose and philosophy

photoboggan is an **in-place** desktop photo browser: folders on disk are the only source of truth, the SQLite catalogue and caches are rebuildable copies, and metadata edits are written back into image files or `.xmp` sidecars. Every network access is optional and blocked globally in offline mode (`invariants.md` §7). Session rules: `../../AGENTS.md`; cross-cutting rules: `invariants.md`.

## Process model

| Piece | Where | Role |
|---|---|---|
| Tauri v2 shell | `src-tauri/src/main.rs` (`fn main`) | Single hidden undecorated `main` window (`tauri.conf.json`). Plugins: `single-instance` (first: refocuses existing window), `opener`, `dialog`. |
| Rust backend | `src-tauri/src/*.rs` | File, DB, decoding, AI, and network work exposed via `#[tauri::command]` in `generate_handler!` (`generated/ipc-commands.md`). |
| Webview frontend | `index.html` + `src/*.js` (vanilla ES modules, Vite) | UI and UI state. Calls backend via `invoke`; reads local images via asset protocol (`convertFileSrc`, scope `**`, `requireLiteralLeadingDot: false` for hidden Linux dirs like `~/.local`). |
| ExifTool | Child processes (`exiftool.rs`) | Single metadata writer: up to 3 persistent `-stay_open` processes (45 s idle timeout, bounded drain at exit). Bundled in `exiftool/`. |
| SQLite | `<data dir>/photos_library.db` (`db.rs`) | WAL mode, one r2d2 pool in `AppState.db_pool` (`RwLock`, swapped by `change_storage_location`). |
| ONNX Runtime | `onnx_runtime.rs` (`ort` `load-dynamic`) | Shared by face detection/recognition and SigLIP 2; loaded on demand from `<data dir>/models/`. |

Startup (`fn main` → `.setup`): initializes `app_log` (`<data dir>/logs/app.log`), `exiftool::init`, `private_maps::init_bundled_style`; resolves data dir (`resolve_app_paths`, `config.json`); runs `init_catalog` (`db::init_core` + every module's `init_schema`); loads thumbnail size/quality from `config.json`; restores window geometry (`restore_window_state`); restores active privacy sets (`privacy::restore`) before any catalogue read; manages `AppState`. Frontend shows the window after first styled paint (`DOMContentLoaded` + 2 rAF; 10 s backend fallback).

## Functional blocks and communication

```
             ┌──────────────────────────── webview (src/) ─────────────────────────────┐
             │ main.js: grid, selection, sort, filters, settings, startup              │
             │   ├─ task-queue.js  (main & background lanes, toasts, tasks modal)      │
             │   ├─ viewer: fullscreen, preview-zoom, drag-drop, list-view, undo,      │
             │   │          timeline-scrubber, slideshow                               │
             │   ├─ panels/views: keywords-panel, description-panel, faces-*, albums,  │
             │   │                location-panel, map-*, histogram, semantic*,         │
             │   │                duplicates*, import-view, stats                      │
             │   ├─ editors/chrome: metadata-writes, date-edit, gear-edit,             │
             │   │                  photo-actions, setup-wizard, settings-search       │
             └───────────────┬─────────────────────────────▲───────────────────────────┘
                     invoke (IPC)              events: scan-progress, scan-detail,
                                               import-media-changed, import-exif-progress
             ┌───────────────▼─────────────────────────────┴───────────────────────────┐
             │ main.rs · runtime · scan · app_log · db · library_sync · keywords       │
             │ exif · exiftool · heif · orientation · rights · date_edit · gear_edit   │
             │ thumbnails · video · faces · face_* · semantic* · hash_tasks            │
             │ duplicates · similar · phash · albums · geolocation · private_maps      │
             │ place_search · privacy · import · import_platform · stats · update_check│
             └──────┬──────────────────┬──────────────────────┬────────────────────────┘
                 SQLite          files on disk          network (ureq, gated)
```

- **IPC & events**: frontend calls `invoke('<cmd>', {camelCaseArgs})` (`generated/ipc-commands.md`). Backend emits `scan-progress` / `scan-detail` (listened in `task-queue.js`), `import-media-changed` (`import-settings.js`), and `import-exif-progress` (`import-view.js`); see `generated/events.md`.
- **Dependency injection**: no feature module imports `main.js`; `main.js` injects host services at `init…(...)`.
- **Map tiles**: `map-tile-protocol.js` (`pbmap://`) is the sole webview network path (`tiles.openfreemap.org`, in CSP `connect-src`), gated by `isMapNetworkAllowed()`; private-zone tiles come from `get_private_tile`.

## Core end-to-end flows

1. **Add folder → scan → grid**: `add_folder` (stores root) → `enqueueScanTask({ kind: 'add', command: 'scan_folder' })` → `scan.rs::run_scan` (`WalkDir` + `rayon` `par_iter` + `library_sync::read_photo` → `mpsc` batches of 500 → `store_read_batch_with_cache`) → `reloadPhotosAfterRescan` → `get_photos_paginated` + virtual scroll.
2. **Thumbnails & previews**: batched `get_cached_thumbnail_paths` → hits via `convertFileSrc`; misses queued (2–6 concurrent, backend cap 6 via `THUMBNAIL_GENERATION_GATE`) → `generate_thumbnail` (RAW embedded JPEG, HEIF via `heif.rs`, video still via `video.rs`); unsupported formats (PNG, CMYK JPEG) fall back to webview canvas + `save_thumbnail_cache`. Fullscreen RAW/HEIF/video uses `get_raw_preview_path` (`raw_previews/`).
3. **Direct metadata writes** (marking, rotation, date, gear): command → `exiftool::path_lock` → `keep_cached_images` (except rotation, which drops oriented caches) → ExifTool write → verification read-back → DB commit + `restamp_photo_caches` (where pixels unchanged).
4. **Right-panel metadata writes** (keywords, title, description, author & rights, map GPS): editors (`registerEditor`, `metadata-writes.js`) buffer pending edits → `applyPending` → `runLocked('apply_metadata_changes')` (queued `kind: 'keywords'` from 20 photos) → `keywords::run_write` (`WRITE_LOCK`, 3 rayon threads, `keep_cached_images`, verification read-back, single transaction) → `take_write_recoveries`.
5. **Duplicates & background hashing**: `duplicates-view.js` queues `kind: 'duplicates'` (`find_duplicates`, `find_similar_images`, `list_duplicate_candidates` + `duplicate-names.js`), ending `ready` until the user clicks "Show". Background precomputation (`precompute_hashes`) shares the low-priority background lane with `semantic_scan`.
6. **Batch rename**: `batch-rename-engine.js` computes names → `preview_rename_batch` dry run → `rename_photos` (`plan_batch` + `execute`, queued from 20 photos); DB keeps `photo_id`, `carry_cache_file` follows new path.
7. **Import**: `import-view.js` runs isolated from `loadedPhotos` (2-pass scan, RAM-only Blob thumbnails/previews, chronological durable copy via `run_import_copy`, targeted `index_imported_photos`, optional chained post-import tasks).
8. **Updates**: `check_for_update` (GitHub releases) → `download_update` (`.msi` / `.deb` / `.AppImage` when `APPIMAGE` is set, SHA-256 verified) → `install_update` (re-verifies hash, runs `msiexec` or opens file manager).

## Where state lives

| State | Location | Rebuildable? |
|---|---|---|
| User metadata | Image files & `.xmp` sidecars | — (source of truth) |
| Catalogue | `<data dir>/photos_library.db` (`generated/db-schema.md`) | Mostly by rescan/re-run (photos, keyword links, imported faces, hashes, `photo_hash_failures`/`photo_phash_failures`, embeddings). **Not rebuildable**: `folders`, `album_nodes`/`album_photos`, unused `keyword_nodes`, `persons` (aliases, hidden, keyword links, merges) & unwritten face states (`photo_face_writes`, `face_keywords`), `private_zones`, `erased_locations`, `author_presets`, `rename_presets`, `import_presets`, `import_devices`/`import_history`, `semantic_dismissed`. |
| Caches & covers | `<data dir>/thumbnails/`, `raw_previews/`, `person_covers/` | Yes (`clear_thumbnail_cache`, `purge_orphan_cache`, cover rebuild) |
| Models & maps | `<data dir>/models/` (`models/semantic/<id>/`), `private_maps/*.mbtiles` | Yes (re-download / import) |
| Logs | `<data dir>/logs/` (`app.log`, `write-recovery_*.log`, `sidecar-conflicts_*.log`, `temp-leftovers_*.log`) | — |
| App config | `<app_config_dir>/config.json` (`AppConfig`) | Defaults if missing; invalid file saved as `config.json.invalid-<sec>` |
| UI settings & backend statics | Webview `localStorage` (`src/defaults.jsonc`) + Rust statics pushed at startup (`configuration.md`) | Defaults |
| Downloaded installer | `<os temp>/photoboggan-update/` | Yes |

## Concurrency model

- **Frontend queues** (`task-queue.js`): `pumpScanQueue` runs foreground tasks sequentially (one at a time); `pumpBackgroundQueue` runs `semantic` and `hash-precompute` one at a time in a parallel low-priority background lane. `familyOf` only governs duplicate-task refusal, not parallelism.
- **3-level backend priority** (`runtime.rs`): Level 0 foreground tasks hold `PriorityGuard` (pauses background lane between chunks); Level 1 interactive/sync work holds `BackgroundPauseGuard`; Level 2 background lane (`semantic` / `hash-precompute`) yields whenever either guard is active.
- **Cancellation**: `scan_cancel_flag(task_id)` → `cancel_scan` sets `AtomicBool` → command calls `release_scan_cancel_flag`.
- **Threads & throttles**: `#[tauri::command(async)]` / `async fn` + `spawn_blocking` / `rayon` (plain `fn` commands run on main thread and must be trivial). Caps: thumbnails 2–6 (backend 6); metadata writes 3 rayon threads / 3 ExifTool processes; incremental sync 2 EXIF threads; `exiftool::path_lock` (16 striped mutexes by `(dir, stem)`) serialises per-photo writes.
- ⚠ sensitive: the task queue lives only in the webview (F5 reload guarded while tasks run), and `change_storage_location` swaps `AppState.db_pool` — never cache `state.pool()` (`invariants.md` §4, §6).

## Offline mode

See single source of truth in `invariants.md` §7.
