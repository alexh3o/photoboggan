<!-- verified: a253fd9 | sources: AGENTS.md, src/locales/en.json -->
# Glossary

Concise definitions of terms used across `docs/development/`. Details live in the linked module docs.

## Files, metadata, formats

- **In-place**: folders on disk are the sole source of truth; catalogue and caches are rebuildable (`architecture.md`).
- **Sidecar**: `.xmp` companion file holding metadata for sidecar formats (RAW, PNG, video…) or all formats when `metadataSidecarOnly` is on; named `photo.ext.xmp` (`appended`) or shared `photo.xmp` (`compatible`) per `sidecarNaming` (`invariants.md` §2.2, `modules/metadata-read-write.md`).
- **ExifTool**: sole metadata writer (`exiftool.rs`), up to 3 persistent `-stay_open` processes.
- **XMP / EXIF / IPTC**: metadata standards (XMP primary; EXIF camera/date/orientation; IPTC also written on JPEG).
- **Pick / reject (flag)**: `none`, `pending`, `picked`, `rejected` (`digiKam:PickLabel`, `xmpDM:pick`, `xmpDM:good`).
- **Colour label / rating**: `xmp:Label` and 0–5 stars (`xmp:Rating` + compatible tags).
- **Read priority**: user-ordered source list per metadata kind; first populated source wins (`0` is a value).
- **RAW**: camera files; never demosaiced — embedded JPEG preview only.
- **Lossless rotation / `view_fix`**: only the orientation tag changes (`orientation.rs`); `view_fix` compensates what the webview's EXIF-only rotation misses (`modules/thumbnails-and-previews.md`).
- **Stored image frame**: coordinates before EXIF orientation, used by face regions (`modules/faces.md`).
- **Date / gear edit**: batch editing of shooting/digitization/modification dates & timezones (`date_edit.rs`) or camera/lens/focal length (`gear_edit.rs`).
- **Image data hash**: 16-byte truncated SHA-256 of pixel-describing bytes, metadata excluded (`modules/duplicates.md`).

## Catalogue and caches

- **Catalogue**: SQLite `photos_library.db` (WAL mode, r2d2 pool via `state.pool()`).
- **Data dir / storage location**: folder holding DB, caches, models, `person_covers/`, `private_maps/`, `logs/` (movable via `change_storage_location`).
- **`config.json`**: pre-UI app config in OS app-config dir (`AppConfig`).
- **`effective_modified`**: `max(image_mtime, active_sidecar_mtime)` used for modification-date sort while `photos.modified` stays strictly the image file's mtime.
- **Thumbnail / Preview**: grid cache `thumbnails/<2 hex>/<hash>.jpg` vs fullscreen RAW/HEIF/video cache `raw_previews/`.
- **`PREVIEW_VERSION` / `LAYOUT_VERSION` / `ALGO_VERSION`**: cache invalidation versions for thumbnails, exact duplicate hashes (+ semantic `hash_version`), and pHash.
- **Scope / All photos**: target set of a search/task (selection, folder ± subfolders, view, library). "All photos" = root tree entry with no folder/album filter.
- **Album / Smart album / Virtual folder**: DB-only manual albums, saved filter queries (nestable), and album-tree containers (`modules/albums.md`).
- **Offline mode**: global block on all backend (`internet_disabled`) and webview map network requests (`invariants.md` §7).

## Keywords

- **Keyword tree / Active keyword**: hierarchical nodes (`keyword_nodes`, `photo_keywords`); only the leaf of an assigned path is active (`modules/keywords.md`).
- **Pending keyword / Write circuit**: buffered edits in right-panel editors (`registerEditor` → `applyPending` → `runLocked` → `apply_metadata_changes`).
- **Hierarchical formats**: digiKam `TagsList`, Lightroom `hierarchicalSubject`, Media Pro `CatalogSets`, Microsoft `LastKeywordXMP`, ACDSee `categories`.
- **`name_key`**: trimmed lowercase name for case-insensitive matching.

## Tasks and concurrency

- **Task / Queue / Family**: long ops routed via `enqueueScanTask` (`task-queue.js`, unique `taskId`, `cancel_scan`); `familyOf` only governs duplicate-task refusal (`modules/main-window.md`).
- **`ready` / `paused` task**: `ready` awaits user click ("Show" / "Show errors"); `paused` resumes with `resumeSince`.
- **Background lane**: low-priority lane (`pumpBackgroundQueue` in `task-queue.js`) shared by `semantic` and `hash-precompute`.
- **`PriorityGuard` / `BackgroundPauseGuard`**: RAII priority guards (`runtime.rs`, Levels 0 and 1) that pause background-lane tasks between chunks.
- **Dirty (face)**: face edit pending write in Faces review.

## Features & app

- **Batch rename recipe**: ordered rename steps with variables; saved in `rename_presets` (`modules/photo-operations.md`).
- **Import view**: isolated SD card / folder importer using 2-pass scan, RAM-only Blob thumbnails/previews, chronological durable copy, and optional post-import task chaining (`modules/import.md`).
- **Face region / states / origin**: rectangle naming a person (`imported`/`detected`/`manual`); states `unknown`, `auto`, `suggested`, `confirmed`, `ignored`, `not_face`, `filtered` (`modules/faces.md`).
- **Person / Cluster / Detector & Recognizer**: keyword-linked identity (display-only alias, undoable merge); DBSCAN unknown face clusters; YuNet + SFace over shared dynamic ONNX Runtime (`modules/face-detection.md`).
- **Semantic / Content search / Relevance cut**: SigLIP 2 embeddings for text/image search and keyword suggestions; slider keeps `cos >= best - delta` (`modules/semantic.md`).
- **Identical / Similar / Name duplicates / Burst**: exact image-data hash, 64-bit pHash Hamming distance, regex name keys; bursts = shots within `burst_ms` (`modules/duplicates.md`).
- **Map mode / `pbmap://` / Private zone / Offline map**: interactive vector map via custom `pbmap://` protocol; MBTiles zones strictly offline when private, cache-only when not (`modules/private-zones.md`).
- **Private photos / Privacy set / Privacy lock**: DB-query hiding by folder path part, keyword, or date range without touching files; lock restricts toggling to Settings (`modules/privacy.md`).
- **Erased location backup**: GPS coordinates saved in `erased_locations` for restore.
- **Single instance / Library sync / Injection / `defaults.jsonc`**: single-window refocus; startup/focus `syncLibraryWithDisk` + lazy `checkPhotoMissing`; `main.js` injects services into modules; single JSONC defaults source.
