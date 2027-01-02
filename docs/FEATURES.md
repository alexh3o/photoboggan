# Vision

I've been taking photos as a passionate amateur and then a passionate dad for 25 years. To me, photos need to be organized & prepared before entering a collection so they can be found again, but this is a repetitive & time consuming process. Ideally, computer time should be spent more for enjoying & exploring your photo collection than working on it.

So photoboggan is made for the hobbyist and family photographer and intends to offer:

- **Smooth** UI: no feature was allowed to impact fluidity
- **Photos first** aesthetics: unobstructed views, no distracting effects
- **Flexible UI** organization 
- Respect of **privacy**
- Effortless handling of **200k+ photo collections**
- Fastest workflow to **enter photos in an organized collection**
  - Rate & cull
  - Face tag
  - Geotag
- Fastest possible UI to **view and find** your photos
- **Safety for the photo files**
  - **Atomic writes** for metadata edits
  - **Error handling & recovery** (restores the initial file, warns if restoring cannot be done so you can manually recover the temp file)
  - **Image pixel data is never touched, written, or recompressed** — photoboggan only edits metadata parts (or sidecars)
  - Warnings or blockers during file/folder operations (existing files, trashless drives, hidden private photos...)
- **In-place by design**: your folders on disk are the only source of truth — no proprietary container, no forced import; database and caches are rebuildable
- **Zero cost at rest**: optional features (AI face recognition, content search, duplicates, maps, List panel) stay completely idle until you enable or use them
- More seriousness than its name suggests

---

# Features

This listing is meant to be an exhaustive list of features for reference, it is not really meant for reading but rather for searching when questions occur.

## Browsing, Viewing & Formats

- **200k+ photo collections**, staying nearly instant after initial indexing thanks to:
  - 50k max thumbnails pagination
  - SQLite (WAL) database
  - 256-subfolder thumbnail caching
  - Rust backend & pure vanilla JS frontend
- **Multiple formats**: standard raster images, **HEIC/HEIF/HIF**, **RAW** (embedded JPEGs only, never demosaiced), and **videos** (OS/ffmpeg thumbnail only, no in-app fullscreen playback)
- **Fast mouse scrolling** (mousewheel or hold and release) with scroll position indicator
- **Adaptive chronological timeline scrollbar** (enabled by default on date-sorted views, toggleable in Display options or with `B`): dedicated gutter with two adaptive period levels (years/months, months/ISO weeks, ISO weeks/days, or days/hours) scaled to the window height, live hover date guide, click-and-drag scrubbing, and top/bottom page buttons on 50k+ paged views
- **Preview & fullscreen views** with **hold-`Z` instant 1:1 zoom & hover pan**, gradual zoom, off-screen neighbour decoding & optional cached-thumbnail preload for instant zapping on large files, optional face boxes, **histogram**, **highlight/shadow clippings**, and optional info overlay
- **List** panel to display files
  - with editable columns:
    - file: extension, size, date created, date modified
    - date taken
    - gear (manufacturer, camera, lens)
    - shoot settings (iso, aperture, focal length, shutter speed, flash)
    - ratings (stars, color and pick/reject flags)
    - file state: analysed for semantic search, similarity hash (yes, expired or none), exact hash (complete, pre-pass, expired or none)
    - geolocation
    - faces quantity or scan status
    - author
    - photo format: orientation, ratio, resolution and megapixels
  - with sorting per columns on 9 possible levels
  - resizable and drag-reorderable columns that adapt to enabled features
  - synchronous selection between grid and list
  - can optionnally synchronize thumbnail grid sorting
- **Compare mode** for 2 to 4 photos with synchronized zoom & pan (toggleable anytime) and direct sub-selection to rate or delete
- **Slideshow** with configurable options
- **Find RAW** matching your JPEG, with tunable pattern rules to fit your folder organization
- **Disk synchronization** at startup, on window focus, and lazily when missing / modified files are encountered
- **Grid pagination bar** (`Alt+PageUp` / `Alt+PageDown`) for views above 50k photos, **visual group separators** (by day, ISO week, month, year, or folder), and **optional thumbnail badges** (RAW, geolocation, content score, best copy)
- **Smart folder tree**: sticky pinned parent folders while scrolling, `Ctrl+Click` multi-folder selection, manual root-folder reordering, optional empty disk folders & photo counts, and configurable startup view (All photos or last open folder)
- **Actionable Info panel**: click **File** to copy the filename(s) (right-click: rename `F2`, reveal `E`, copy name/path, open with); click **Folder** to jump to it (right-click: go to folder, reveal `E`, copy path); click **Date taken** to filter on that day or range (right-click: day, `±3 days`, month(s), year(s), or edit date); right-click **Dimensions** to resize (`S`); click **Camera** or **Lens** to filter (`Ctrl+Click` adds, `Alt+Click` excludes; right-click: filter modes or edit); click any **Exposure** sub-value (or range) to filter on it (shutter speed uses `±1 EV` for single values; right-click: filter or edit focal length); clickable keywords to filter; active `.xmp` sidecar name (click to reveal); click-to-edit on title, description and author/rights fields; and a composite summary for multi-selections (`Ctrl+I` toggles between *Selection (N)* and the active photo: media count, folder or *Multiple folders*, date range, MP range, total size, exposure ranges, common and partial keywords). Rows with a context menu highlight on hover (`default` cursor when there is no left-click action).

## Selection, Rating & Culling

- **Flexible massive selections**: combine and chain multiple `Ctrl` or `Shift` + Clicks in any direction to add individual photos or multiple ranges
- **Fast rating & culling**: star rating, color labels, and pick/reject flags via rating bars, keyboard shortcuts, and optional auto-advance
- Emphasize selection on hover by optionally darkening unselected photos
- **Configurable marking bar placement** (pinned in the Info panel, floating over the grid, or hybrid)
- **Optional color labels & pick/reject flags**: disable either in Settings to declutter the UI while keeping values read and stored in the catalogue

## Organization: Folders, Albums & Keywords

- **Virtual albums**:
  - Manual albums (user-picked photos)
  - Smart albums (dynamically updated from saved filter criteria)
  - Virtual folders to organize albums
  - **Nested smart albums** inside manual or smart albums to filter down further
  - Drag-and-drop photos into or between manual albums, reorder or recursively copy albums/folders, save the current view (including disk folder & visible map bounds) into a smart album, replace album content with the selection, unsaved-change guards, and Undo for manual album edits
- **Fast keywording workflow**:
  - hierarchical keyword tree (add, create, rename)
  - auto-completion with a list sorted by shortest match first, followed by your most frequent keywords
  - batch editing that respects untouched keywords on individual photos
  - shortcuts to start tagging immediately, write to files, activate ancestors
  - toggle between all keywords and selection-only (`Ctrl+K`), **Unify** selection keywords, and Reset pending edits
  - disk-wide rename & delete (with homonym warnings, keeping the node if any file fails), optional auto-apply on selection change, and ExifTool pre-warming on first edit
- **Title & description** editing (single or batch)
- **Batch shooting date (date taken) & timezone editing**: set a fixed date/time (with optional per-photo increment or keeping existing times), shift dates manually or from a reference photo, initialize from OS file creation/modification dates, or set/clear UTC timezone offsets (preserving displayed time or converting the UTC instant); optionally update digitization date, EXIF modification date, and OS file modification date, with a live paginated before → after preview, shared-sidecar conflict detection, and session Undo
- **Batch camera, lens & focal length editing**: camera manufacturer and model, lens, and focal length, autocompleted from the collection, with an *only files without…* filter, a paginated before → after preview, shared-sidecar conflict detection, clearing a value (restoring the original EXIF value on sidecar formats), background task from 20 files, and Undo
- **Batch author & rights info** (multi-author, copyright, credit, usage terms, and author e-mail), with quick creation and recall of author presets
- Quick search directly inside the Folders, Albums, and People sidebar blocks
- **In-place folder management**: create subfolders and rename tracked subfolders without losing catalogue IDs, albums, or caches

## Filtering & Search

- **Multi-criteria filtering** (with include/exclude tags and autocomplete):
  - Filename & file format
  - Keywords (included or excluded, optionally with entire subtrees `~`, even from inactive parent keywords)
  - Face count (min/max) & face scan status (unscanned / needs review / scanned)
  - Content analysis status (analysed / not analysed)
  - Failed-files filter (isolate photos that failed a metadata write while keeping pending edits)
  - Quick chip controls (middle-click to remove, right-click to toggle include/exclude) & transparent SQL prefiltering on 50k+ scopes
  - Location (visible map bounds)
  - Rating, color label & pick flag
  - Exposure settings: aperture, shutter speed, ISO, focal length, flash
  - Gear: camera & lens
  - Author
  - People in the photo
  - Date ranges via calendar picker or fast & flexible direct date-range input
  - ...
- **Always-on toolbar search** (keywords + title/description with `View` / `Library` scope toggle, available even when AI Content search is disabled; when AI is enabled, results are tiered as Keywords → Title / description → Content)
- **Content analysis & search** with **SigLIP 2** *(optional, 100% local AI, disabled by default; requires an initial scan — a few hours for 100k+ photos)*:
  - Natural-language **text search** (with relevance cut slider)
  - **Find similar images** (same place, type of photo, mood...)
  - **Keyword suggestions** based on similar keyworded photos (remembering rejected suggestions)
  - **Coverage statistics** separating up-to-date, expired (pixels changed since the analysis) and not-yet-analysed photos
  - **Find photos that may match a keyword** (by examples or keyword name)
  - **Optional suggestions in the keyword filter**, combined keyword + content search, and a **keyword exclusion list** (never suggest selected subtrees such as camera gear)
  - **Switchable scope** (current view or whole library), **no re-analysis after metadata-only edits**, optional **simultaneous similarity hashing**, and **automatic RAM release** after 5 minutes of inactivity
- **Duplicate & similar photo search** *(hashes computed once, cached and resumable)*:
  - **Exact duplicates** (same pixel data, metadata excluded)
  - **Very similar photos** (perceptual hash, with optional burst exclusion)
  - **Duplicates by filename**
  - **Pre-flight estimate** before a long first search: number of photos to hash, RAW share and cached-thumbnail fast estimate
  - **Background precomputation** from Settings > Search > Duplicates: exact hashes in pre-pass (headers) or full pass (whole image data), similarity hashes, or both, with RAW included or excluded, adjustable speed, and optional automatic hashing of new photos
  - **Shared low-priority lane** with content analysis; hashing pauses during foreground work and interactive duplicate searches, saves progress in chunks and resumes where it stopped
  - **Unreadable files** are excluded from later attempts and reported with a log; hashes stay valid after metadata-only edits made in photoboggan
  - **Results stay in the task list** until shown or dismissed, even when no duplicate is found
  - **Coverage in statistics and list columns**: exact hash state (complete, pre-pass, expired, none), similarity hash state, and hash coverage in Collection statistics
  - **Compare a selection or folder against the whole library**, and optionally combine **filename + image data** in one search
    - **Customizable "Best copy" ranking** (preferred path, pixels, file size, rating, date, short name...) with **Select all except best** (never auto-deletes; guards against mixed RAW+JPEG groups or filtered-out best copies)
    - **Rotation/mirror tolerance** and flat-image exclusion for similar photos, plus **group sorting** (count, total size, path)

## People & Faces *(optional, 100% local AI, disabled by default)*

- **Detection with YuNet** and **recognition with SFace**, supporting multiple centroids per person to accommodate age variation through life
- **Fast, reliable faces review workflow**:
  - Recognized faces are sorted by algorithm confidence (or grid order) and filterable by status and origin (*Detected*, *Imported*, *Manual*)
  - Recognition learns and adjusts instantly from your confirmations
  - Batch operations & keyboard shortcuts
  - Optional **RAM-only high-resolution re-cropping** for blurry faces (`64`/`96`/`120 px`, from JPEG/RAW/HEIC originals with zero disk writes)
  - Available photo preview panel to keep faces in context
  - Delayed batch write to files in Faces review to limit disk accesses (while direct edits on Preview/Fullscreen overlays auto-write when leaving the photo)
- **Group unknown faces** by similarity automatically (clustering) 
- Draw **manual face regions** in previews and fullscreen views (`Shift`+drag or `Alt`+`V`)
- Person aliases, cover photos, undoable person merges, and conflict resolution when syncing people with keywords
- **Import existing face regions without AI**: reads MWG, Microsoft Photo, and ACDSee regions with configurable read priority (independent of AI face detection)
- **Dedicated People view** (large high-res cover crops from originals, adjustable tile size, search) alongside the Faces review grid
- **Adjustable quality thresholds** (size, confidence, sharpness) with **instant reclassification without rescanning**, plus full review states (*Ignored*, *Not a face*, *Filtered*)
- **Person & face maintenance**: hide people, clean up people with no faces, erase face data on a selection, discard pending face writes, automatic **geometry-change detection** (flags externally cropped/rotated photos for review), and **preservation of non-face MWG regions** (`Pet`, `Focus`, `BarCode`...)

## Maps & Geolocation *(optional, disabled by default)*

- View geotagged photos in the **Info panel map widget** (one-click copy of decimal coordinates, private-place padlock) or in full **Map mode** (with bundled light/dark styles, refreshable or resettable)
- **Drag & drop** or **right-click** (*Place selection here*) to assign pending positions, with overwrite confirmation, plus **grid filtering by visible map area** (saveable in smart albums)
- **Erase geolocation** (with local backup in the catalogue to allow restore; safely refuses EXIF GPS removal on sidecar formats — or on JPEG/HEIC when XMP sidecar-only mode is enabled — where the original would remain geotagged)
- **Download map zones** or **import offline MBTiles files** (100% offline, with automatic real tile-footprint shape), and toggle any zone between **Private** and standard **Offline map**. **Private zones** are strictly offline map tiles that never fall back to remote tile providers.
- **Place search** *(when internet connection is enabled)*

## Privacy ("Private Photos")

- Quickly hide/unhide photos across the entire app (grid, counts, empty folders, albums, duplicates, faces, people linked to hidden keywords, and filter autocomplete) without modifying files on disk — **restored before first paint** so hidden photos never flash at startup
- Cumulative, user-defined criteria sets combining:
  - Folder paths or substrings in paths
  - Keywords
  - Date ranges (date taken, falling back to file creation/modification dates for undated photos)
- Optional **shield lock** to prevent quick toggling outside Settings
- Safety blocker preventing folder deletion while privacy sets are active

## Metadata Engine & File Safety

- **Embedded or XMP sidecar-only metadata writing with ExifTool** (bundled or custom executable ≥ 12.00, using a persistent process pool): by default writes XMP, IPTC (recomputing IPTC Digest), and EXIF **in-container for JPEG and HEIC/HEIF**, and `.xmp` sidecars for other formats; optional **XMP sidecar-only mode** writes all formats exclusively to `.xmp` sidecars without modifying original files (seeding first-time JPEG/HEIC sidecars from embedded XMP and resolved read-priority fields without duplicating camera EXIF or EXIF GPS), while preserving `lang-alt` translations and refusing symlinks or read-only files
- **Metadata reading** across major standards (EXIF, IPTC, XMP) and schemas (digiKam, Lightroom, Media Pro, Microsoft, ACDSee...) with user-editable per-field reading priority
- Reads embedded XMP first with fallback to `.xmp` sidecar in embedded mode (if deleting metadata fails because of persistence in a sidecar, the user is offered to reveal the sidecar); in sidecar-only mode, an existing `.xmp` sidecar is authoritative while files without a sidecar follow the configured read priority
- **Configurable & safe sidecar targeting**: choose between `photo.ext.xmp` (default, one sidecar per format) and `photo.xmp` (shared across same-stem siblings for Capture One / Lightroom compatibility), with automatic migration on write (plus optional OS-trash cleanup of unshared old sidecars), immediate sibling refresh in the grid, safe copy/keep handling when moving or deleting one file of a pair, and conflict logging
- **Atomic writes**, **post-write verification** (every write is re-read and checked), and **ExifTool failure recovery** with detailed logs
- **Files left in an incomplete form** during an unlucky crash of app, exiftool or computer during a metadata write are detected on new files scans
- Full metadata inspector & file-dates details
- Undoing an operation on a file that has been modified outside of photoboggan between modification and undo attempt opens a warning dialog
- Overwriting a file during copy or resize asks for confirmation and sends the overwritten file to the system trash
- **Caches survive metadata-only edits**: thumbnails, previews, duplicate hashes, and content embeddings are automatically carried over or restamped without regenerating or re-analysing
- **External sidecar edits, deletions, rotations & Windows case-only renames** detected during disk sync without duplicating entries or losing albums/faces (external sidecar orientation changes automatically invalidate cached thumbnails/previews)
- **Strict Windows Recycle Bin check** (aborts rather than silently permanently deleting when a Recycle Bin was expected) and **defensive `config.json` handling** (corrupted configs are set aside, never overwritten with defaults)
- **Paginated failure reports** letting you isolate failed files in the grid and retry pending edits

## File Operations & Maintenance

- **Batch copy & move** (via dialogs or drag-and-drop onto folders, with a size/date conflict dialog, safe sidecar handling, and optional cross-drive move verification) & **copy original files (and optionally their active `.xmp` sidecars) to the OS clipboard**
- **SD card & folder import** into a tracked library folder: event-driven card detection with a toolbar badge, **100% RAM-only thumbnails & previews** (no disk cache, no WebView file locks blocking ejection), **safe card ejection** (with library-volume guardrails), source tree with type/date filters, *Since last import*, and **multi-column list sorting (up to 9 levels)**, **per-device import memory** (allow/block lists, history purge & 30-day retention), favorite/recent destinations, date-based or custom subfolders (optionally split by type), collision policy (skip / rename / ask), saved recipes, **SHA-256 verification for videos**, targeted indexing of copied files only, and chained post-import tasks (batch rename, integrity check, faces, duplicate hashes, content analysis). Source files are never modified or deleted.
- **Batch resize** to JPEG or PNG (max side or percentage, never enlarges), with optional metadata/markings stripping, **optional patched `.xmp` sidecar copy** (orientation reset, rotated face regions, marks kept or stripped), and **optional relative folder hierarchy preservation**
- **Batch lossless rotation** (no recompression, via orientation metadata only; pixel data is never modified; deduplicated on shared `photo.xmp` and safely refused if same-stem siblings in the same folder have conflicting native EXIF orientations)
- **Undo** support for markings (rating, color label, pick/reject flag), renaming, rotations, date edits, camera / lens / focal length edits, faces review operations with a history modal with up to 20 last operations
- **Renaming** (one photo, `F2`) and **batch renaming**: build a recipe of steps (replace, insert or delete text) using variables (date taken in ISO 8601 symbols, camera, lens, counter, author), reuse saved recipes, review a full before → after preview, with collisions detected up front (nothing is overwritten, `.xmp` sidecars follow), and undo the whole batch
- **Delete to OS trash** (with upfront warnings when a drive has no trash and deletion will be permanent, or when a folder contains unrecognized/uncatalogued files)
- **Open with**: editable list of external apps per file type (Raster / RAW / Video)
- **Show in OS explorer** and **Show in its folder** (from albums, search results, or whole-collection views)
- **Integrity check scan** to detect corrupted files (including truncated progressive JPEGs, with per-file timeouts for stalled shares), **exportable text + Excel-safe CSV reports**, generate missing thumbnails and, optionally, compute duplicate hashes in the same pass
- **Filterable collection statistics** (by camera, root folder, format, preset or custom period) with an **adaptive time chart** (day / week / month / year / decade), top gear, exposure settings, stacked count & size bars per extension, ratings, top keywords (with **All / Leaves only** toggle), geolocation, faces, content-analysis coverage, and duplicate-hash coverage
- **Purge orphan thumbnails** (manually from Settings or automatically after a full rescan, safely skipped when a tracked drive is disconnected)

## Interface, Performance & Offline Control

- **Flexible workspace** on every screen (main, map, people, and face review views — except fullscreen): toggle and resize the info/keywords/description panel, library/filters panel, preview panel, and toolbar
- **Flexible display**:
  - masonry, justified, **framed**, or square-cropped thumbnail grid;
  - thumbnails: adjustable size & spacing; adjustable rounded corners;
  - sort files by date taken, modified, or filename;
  - **system**, dark, or light theme;
  - **immersive mode (`F11`)**, **auto-hiding toolbar (`T`, hover to reveal)** with narrow-window compact mode, and **themed custom tooltips**;
  - custom bundled fonts, UI/text scaling, selection/button colors;
  - single-instance window with multi-monitor geometry safety
- **First-launch setup wizard** (language, interface size, Internet access & update checks, metadata storage, sidecar naming & color/pick labels, optional AI/map features with model downloads, photo folders, tips), relaunchable from Settings > General
- **Live search inside Settings (`Ctrl+F`)** across every tab (including disabled features, with per-tab match counts and breadcrumb jump links)
- **Shortcuts everywhere**, with an **in-app shortcut guide** and informative tooltips
- **UI responsiveness first**: all heavy operations run at low priority in a cancellable/pausable **task queue** (paused or interrupted folder scans resume where they left off after a restart), with a dedicated background lane for content analysis and duplicate hash precomputation that pauses for foreground tasks
- **Customizable storage location** for database, thumbnails, previews, models, and offline maps (choose an SSD!), plus configurable thumbnail cache resolution & quality
- **100% Offline mode**: blocks all outbound requests while keeping all core & AI features usable via manual import of face models, content analysis models, and map zones; fonts and map styles are bundled (no calls to remote CDNs)
- **Opt-in in-app update checker** (disabled by default) with SHA-256 verified downloads, a persistent update notification, a manual **Check now** even when automatic checks are off, an opt-in beta channel, and **AppImage** support on Linux *(disabled in Offline mode)*
- Available in **English, French and Spanish** (Windows multi-language `.msi`, Linux `.deb` & `.AppImage`)
