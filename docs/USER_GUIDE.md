# Photoboggan User Guide

Photoboggan is a fast, lightweight photo browser and organizer for your computer. It works directly on the folders you already have: no import, no copy, no proprietary library. Rate, color-label, pick or reject, keyword, compare and filter your photos, and everything you add is stored in the standard way, so other programs (digiKam, Lightroom, Windows Explorer…) see it too.

> **Beta software.** Always keep a complete backup of your photos.

## Contents

1. [Getting started](#1-getting-started)
2. [Interface overview](#2-interface-overview)
3. [Browsing and finding photos](#3-browsing-and-finding-photos)
4. [Organizing photos](#4-organizing-photos)
5. [Keywords, titles, author and metadata](#5-keywords-titles-author-and-metadata)
6. [File safety](#6-file-safety)
7. [People and face recognition](#7-people-and-face-recognition)
8. [Maps, geolocation and private zones](#8-maps-geolocation-and-private-zones)
9. [Private photos](#9-private-photos)
10. [Collection statistics](#10-collection-statistics)
11. [Settings](#11-settings)
12. [Keyboard shortcuts](#12-keyboard-shortcuts)
13. [Troubleshooting](#13-troubleshooting)

---

## 1. Getting started

### Install

Download the installer for your system from the project's [Releases page](https://github.com/alexh3o/photoboggan/releases).

- **Windows:** run the multi-language `.msi` installer (English, French, Spanish). Windows may warn that the publisher is unknown; choose *More info* then *Run anyway*.
- **Linux (Debian/Ubuntu):** install the `.deb` package (`sudo dpkg -i photoboggan_*.deb`, then `sudo apt-get install -f` if dependencies are missing). Linux support is less tested than Windows.
- **Linux (AppImage):** make the file executable (`chmod +x photoboggan_*.AppImage`) and run it; no installation needed (requires `libwebkit2gtk-4.1` and `perl` on the system for ExifTool).

### First launch

#### 1. Setup wizard and useful first settings

On a fresh install, a 5-step **First-time setup wizard** guides you through:

1. **Language**, **Interface size**, **Internet access** (Offline mode), and **Update checks**.
2. **Metadata storage** (in-file vs XMP sidecars only), **Sidecar naming** (`photo.ext.xmp` or `photo.xmp`), and **Labels** (color labels, pick / reject flags).
3. **Optional features** (Content search, Face detection + model downloads, Maps + Offline / private zones).
4. **Watched photo folders**.
5. **Quick tips** (`G`, `T`, right-click, toolbar).

You can relaunch the wizard anytime from ⚙️**Settings > General**, or fine-tune these key options in ⚙️**Settings** before scanning a large collection:

- **General:**
  - Choose the **Language** (English, French or Spanish) and whether **At startup, show** opens **All photos** or the **Last opened folder**.
  - Enable **Offline mode** if you want Photoboggan to never connect to the Internet (models must then be installed manually from a folder, and online map tiles, place search, map zone downloads, and update checks are disabled).
- **Storage:**
  - Check **Storage location** first if you want the database, thumbnails, and AI models on a fast SSD rather than the default folder.
  - Review **Thumbnail cache > Max resolution** (1024 px by default, the largest available — recommended for clearer crops in the Faces review, though 512 or 768 px saves disk space; changing it later clears existing thumbnails) and **Thumbnail quality** (*Normal* is enough in most cases).
- **Optional features (disabled by default):**
  - **Maps:** Enable the map if desired, and optionally define your home or sensitive areas in **Maps > Offline / private zones** before browsing geotagged photos so remote map requests are never sent for those coordinates.
  - **Faces:** **Read face data** is on by default (reads existing face regions from other software); enable **Enable detection and recognition**, then click **Download** (~56 MB on Windows; Windows/Linux 64-bit) or install from a folder if offline.
  - **Search:** Enable **Content search** and click **Download** (~785 MB) or install from a folder if offline.
- **Metadata:**
  - Check **Reading priority** if your photos may contain conflicting metadata across formats (EXIF, IPTC, XMP, digiKam, Lightroom…), and **XMP Sidecar** options if you want to write exclusively to `.xmp` sidecars or use `photo.xmp` naming, as changing these later may require rescanning the collection.
  - Enable **Pick / reject flags** under **Labels** if you plan to use them (they are off by default).

#### 2. Add photo folders to the collection

Tell Photoboggan where your photos live by adding one or more root folders (subfolders are included automatically). On a large collection, consider testing with a smaller folder first to confirm your settings.

1. Open ⚙️**Settings > General > Library**.
2. Click **+ Add folder** and pick a folder containing photos. Photoboggan queues a scan and displays the photos once done.
3. Repeat for any other root folders. Progress is shown in **Running tasks** (hourglass icon).

The initial scan reads every photo and its metadata, so it can take a few hours on very large collections. It can be **paused** and resumed at any time (including across restarts); already-scanned photos are kept.

#### 3. Feature scans (optional)

Once your folders are indexed, you can prepare the optional features by launching their scans. Scans can be queued; note that **content analysis** and **duplicate hash precomputation** share a low-priority background lane that pauses while folder, face, or duplicate scans are running:

- **Faces:** Right-click a root folder > **Faces > Detect and recognize faces (unscanned photos)**, then click **Start**. It uses cached thumbnails (generating missing ones). If you stop it and resume later, choose **(unscanned photos)** so already-scanned photos are skipped.
- **Content search:** Right-click **All photos** (or a folder) > **Find > Analyse content**, or use **Analyse the whole library** in ⚙️**Settings > Search**. You can stop it at any time; photos whose pixels have not changed are skipped when you run it again (photos modified since their analysis are shown as *expired* in Statistics and are analysed again).
- **Duplicate hashes (exact and similar):** open ⚙️**Settings > Search > Duplicates** to precompute them for the whole library, or simply start a duplicate search. The first pass takes time (similarity hashes are faster when thumbnails are already cached), is cached once per photo, can be interrupted and resumed, and makes later searches much faster. Before a long first search, Photoboggan shows an estimate and lets you cancel.

### Supported files

| Type   | Formats                                                |
| ------ | ------------------------------------------------------ |
| Images | JPG, JPEG, JFIF, PNG, WebP, AVIF, GIF, BMP, HEIC, HEIF, HIF |
| RAW    | ARW, CR2, CR3, NEF, NRW, DNG, RAF, ORF, RW2, RAW, PEF  |
| Videos | MP4, MOV, AVI, MKV                                     |

- **RAW files** are never developed. Photoboggan shows the JPEG preview embedded in the file by the camera, which is quick but can be lower resolution than the real photo. To open them, set an application of your choice in ⚙️ Settings / Applications / RAW: shortcut O will use the first app in your list.
- **Videos** show a still thumbnail only. Double-click opens the video in your system's default player. Thumbnails come from Windows' own thumbnailer, or from `ffmpeg` if it is installed.

---

## 2. Interface overview

| Area            | Toggle<br>Shortcut | What it does                                                                                                                                                                                                                                                                                                                                                                                                        |
| --------------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Top bar**     | `T`                | Toggles for the **Library** panel (`N`), <img src="https://cdn.jsdelivr.net/npm/lucide-static@latest/icons/scan-face.svg" width="20" height="20" alt="scan-face" /> **People** view, **Import** (when a photo card is detected or the import view is open), **Compare** mode (`X`), **Preview** (`P`), **Map** (`M`), **List** (`L`), and **Info** (`I`) panels<br/>**Search box** (keywords, title & description; plus AI content search when enabled) with **View / Library** scope toggle<br/>Buttons for **Display**, **Sort**, **Running tasks**, and **Settings**. |
| **Left panel**  | `N`                | **Folders** tree<br/>**Albums**<br/>**People** list (if face reading is on)<br/>**Filters**.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| **Center**      |                    | The thumbnail grid (and the floating marking bar when **Display > Marking bars location** is *Floating bar* or *Hybrid*).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| **Preview**     | `P`                | Larger view of the selected photo(s).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| **Right panel** | `I`/`K`/`D`        | Three tabs: **Info** (file and camera data, author and rights, location map, histogram, selection summary, and the **Labels** / selection marking box at the bottom), **Keywords**, **Description** (title, description, author and rights).                                                                                                                                                                                                                                                                                                                                                                                                                     |
| Map             | `M`                | Map panel placing the photos with geolocation data. Enabling "This Zone" filters the grid for photos that belong to the visible map area.                                                                                                                                                                                                                                                                           |
| People          |                    | List of people with faces in the collection.                                                                                                                                                                                                                                                                                                                                                                        |
| List            | `L`                | List of photo files, with custom selection of displayed columns and multi-level sorting                                                                                                                                                                                                                                                                                                                             |

Panels can be shown or hidden (see [shortcuts](#12-keyboard-shortcuts)) and resized by dragging their edges. The same panel toggles and resizing work in the **Map**, **People** and **Faces review** views (not in fullscreen). Press `F11` for immersive mode, which hides the title bar and taskbar.

**Toolbar:** right-click the top bar for more options — immersive mode, **auto-hide** (the bar reappears when the pointer reaches the top of the window; shortcut `T`), **show all labels**, and panel toggles.

**Quick search in the sidebar:** the **Folders**, **Albums** and **People** blocks each have a magnifier in their title row (shown on hover). It filters the list live as you type, keeping the ancestors of matching entries, and never changes your selection or the fold state of the tree.

### Running tasks

Every long operation (folder scan, integrity check, copy / move / resize, import, batch rename, keyword write, face detection, duplicate search, duplicate hash precomputation, model or map-zone download, update download) goes through a single **task queue**, shown by the hourglass button (**Running tasks**) and by one toast per task.

- Tasks run **one at a time**, in the order they were requested. **Content analysis** and **duplicate hash precomputation** share a separate, low-priority background lane: it runs alongside the queue and pauses automatically whenever foreground work or an interactive duplicate search needs the machine.
- Folder scans can be **paused** and resumed, even after a restart. **Stopping** any task keeps everything already done.
- Duplicate searches and hash precomputation show their progress, phase and estimated time left; they save in chunks, so a crash loses at most the current batch.
- A finished duplicate search (or a batch rename that left some files unrenamed) stays in the list as a result entry until you click **Show** or **Dismiss**. Hash precomputation that met unreadable files also stays as **Show errors**, with a log.
- Starting a scan already covered by a running or waiting task of the same kind is refused with a message: nothing is queued twice.
- Closing the app with running tasks or unsaved changes asks for confirmation, and reloading the window (`F5`) is refused while tasks run.

---

## 3. Browsing and finding photos

### Viewing

- Click a folder to see its photos. Turn **Include subfolders** on or off in **Display**. The **fold** button next to the **Folders** title folds or unfolds the whole tree, and root folders are shown differently from their subfolders. `Ctrl`+click several folders to combine them in one view. The order of the root folders can be changed in **Settings > General** (drag handle or arrows).
- **Click** a thumbnail to select it and see it in the preview. **Double-click** (or press `F`) for fullscreen.
- In the grid, `←` / `→` select the previous/next photo and `↑` / `↓` the photo above/below (any layout).
- In preview and fullscreen: `←` / `→` for previous/next, `+` / `-` to zoom, `*` to switch between actual size and fit-to-window. `Ctrl`+mouse wheel also zooms. Holding `Z` gives an **instant 1:1 zoom** centred on the point under the cursor, in the preview (compare included) and in fullscreen; releasing it restores the previous zoom and position. While `Z` is held, the mouse wheel zooms around the cursor. Panning is gradual and can be combined with zooming at any time.
- Fullscreen extras: `D` shows photo info, `R` shows a rating bar, and `V` cycles the face frames (on hover, always, hidden).
- **Histogram and clippings:** `H` cycles *histogram*, *histogram and clippings*, *clippings only* and *off* (clipped shadows and highlights are colored on the image in preview and fullscreen). The histogram shows at the bottom right of the grid, the preview or fullscreen; click it to switch between luminance and RGB. For RAW files both are computed from the embedded JPEG preview. The clipping options are set in **Display**.
- **Slideshow:** `F10` starts or stops it (on the selection if it has 2 photos or more, otherwise on the whole view); `Space` pauses and resumes. Delay, **Loop** and **Random order** are in **Settings > Misc > Slideshow**.
- **Show in its own folder:** in *All photos*, albums, search results and other whole-collection views, the photo's context menu jumps to the folder that contains it.
- **Info tab details:** rows are focused on fast browsing and filtering, while file-modifying actions stay safely in context menus:
  - **File:** click copies the filename(s); right-click offers **Rename…** (`F2`), **Show in file explorer** (`E`), **Copy name(s)**, **Copy path(s)**, and **Open with**.
  - **Folder:** click jumps to the folder in the tree; right-click offers **Go to folder** (when not already active), **Show in file explorer** (`E`), and **Copy path**.
  - **Date taken:** click filters on that day (or the displayed date range in multi-selection); right-click offers **This day** / **This range**, **±3 days** (single day), **This month** / **These months**, **This year** / **These years**, and **Edit date taken…**. Hovering also shows the file's creation and modification dates on disk.
  - **Dimensions:** no left-click action; right-click offers **Resize…** (`S`).
  - **Camera** and **Lens:** click filters on that field (`Ctrl`+click adds, `Alt`+click excludes); right-click offers the filter modes and **Edit camera…** / **Edit lens…**.
  - **Exposure:** click any individual value or range (`focal`, `aperture`, `shutter` in `±1 EV` for a single value, `ISO`, `Flash`) to filter on that parameter alone; right-click lists the filterable parameters and **Edit focal length…**.
  - **XMP sidecar** reveals the active sidecar in the file manager, and **Title**, **Description** and the author/rights rows open the Description tab. Rows with a context menu highlight on hover (with a default cursor when there is no left-click action). **Photo info** (`J`, context menu) opens a full metadata inspector (EXIF, XMP, IPTC) read live from the file.
- **Multi-selection summary:** with several photos selected, the Info tab shows a composite summary instead of the active photo: number of photos/videos, folder or *Multiple folders*, date range (with how many photos have no date), total size, dimensions (an MP range when they differ), camera and lens when shared (otherwise *Multiple values*), exposure ranges, common keywords and partial keywords with counts, and shared author/rights. The switch at the top of the tab (or `Ctrl`+`I`) toggles between **Selection (N)** and **Active photo**, the latter showing the active photo's full details.
- Scrolling the grid with the mouse wheel is fast and fluid, and a scroll position indicator helps you find your way in long lists (it shows the date or filename of the first visible photo, following the active sort). You can also **grab the grid and drag** to scroll, with inertia when you release.
- **Chronological timeline scrollbar:** on views sorted by date taken or date modified, an adaptive timeline replaces the vertical scrollbar in a dedicated right gutter (enabled by default; toggle in **Display** or press `B`, with automatic fallback to the standard scrollbar on non-date sorts). It shows two period levels adapted to the date span and window height (years/months, months/ISO weeks, ISO weeks/days, or days/hours), displays a horizontal date guide on hover, lets you click or drag to scrub, and adds top/bottom page buttons on views above 50,000 photos.
- **Very large views:** a folder view with more than 50,000 matching photos is shown **one page of 50,000 at a time**, with a page bar at the top of the grid (`Alt`+`PageUp` / `Alt`+`PageDown` to change page). Filters are applied before the cut, so every matching photo is reachable; on paged views, exclusion filters, the face filters and the analysis filter only narrow the current page.

### Selecting

- `Ctrl`+click adds or removes a photo. `Shift`+click selects from the last click. They can be combined several times and in any direction for one selection.
- `Ctrl`+`A` selects all.
- **Deselect all** is the cross button in the Selection box.

### Display and sorting

**Display** (grid icon):

- **Thumbnails grid:** *Square*, *Framed*, *Justified* (full rows, no cropping) or *Waterfall* (masonry).
- Thumbnails **rounded corners**: no (perfect square angles), light / medium / strong or max (makes square thumbnails round). Rounded corners need a gap: choosing one sets the spacing to at least *small*.
- **Badges for geolocation / RAW format**: display a small badge on thumbnails to indicate geolocation data / RAW format
- **Thumbnail spacing** and **Size** (96 to 1024 px).
- **Chronological timeline scrollbar** (`B`): switches between the adaptive timeline gutter (on date-sorted views) and the standard vertical scrollbar.
- **Theme** (*System* — default, *Dark*, or *Light*), **Text size**, **Selection color**, **Active Buttons color**, and **Dim unselected photos on hover**.
- **Interface** section: **Marking bars location** (*Off*, *Info panel*, *Floating bar*, or *Hybrid* — default: Info panel when open, floating bar otherwise), **Dim unselected on hover**, and **Map widget in Info panel**.
- **Histogram** section: *Show histogram*, *Display clippings on image*, *Clippings display* (*Red / blue* or *B&W pulse*), and *Clipping range* (0–20 / 255).
- **Interface font**: choose the font used by the interface.
- **Folders** section: *Include subfolders*, *Show folders without photos* (empty disk folders) and *Show folder's photo counts*.

**Sort** (arrows icon): by **Date taken**, **Date modified** or **Filename**, ascending or descending, with optional separators (by day, week, month, year, or by folder when sorting by name). More powerful sorting options can be activated with the **List** Panel, which will then override the normal sorting options.

### List panel

The **List** panel (`L`) shows the same photos as a table, sharing the preview column. Selection stays synchronized with the grid in both directions: clicks, `Shift`/`Ctrl` ranges, double-click for fullscreen and the same right-click menu.

- Choose the displayed columns from the header menu: file name, extension, size, creation and modification dates, date taken, manufacturer, camera, lens, shooting settings (ISO, aperture, focal length, shutter speed, flash), rating, color label, pick flag, geolocation, face count or face-scan status, author, orientation, ratio, resolution, megapixels, the analysis state (content search), the duplicates scan status (similarity hash, exact hash). Columns can be reordered (filename stays first) and resized; the choice is remembered.
- Click a column header to sort by it; `Ctrl`+click adds sort levels, **up to 9**. Missing values always sort last.
- **Synchronize grid sort** (on by default) makes the thumbnail grid follow the list's sort order; group separators are then hidden. It is disabled on paged views (over 50,000 photos), and duplicate / content-search results keep their own order.

### Filters

Filters are in the left panel and **combine with each other**. The grid shows the number of matching photos; the cross button next to **Filters** clears everything.

| Filter                | How it works                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ratings & Colors**  | Five clickable stars (click the active star again to clear), a *∅* chip for unrated photos, a *≥ / =* toggle (at least / exactly N stars), plus one or more color labels (a photo matches any selected color) and, if enabled, pick / reject flags.                                                                                                                                                                                           |
| **Keywords (&)**      | Choose keywords; photos must have **all** of them.<br>Add keywors with `Alt`+`Click`/`Enter` to show photos excluding them. Use `Shift`+`Enter`/`Click` or `Ctrl`+`Enter`/`Click` to include/exclude descendants.<br>Hitting `Enter` or `Click` without `Shift` or `Ctrl` will act depending on **Include/Exclude children** setting in Settings > Metadata > Keywords.<br/>Ctrl+click a keyword in the Keywords tab to add it to the filter. |
| **Filename**          | Type text (3 characters minimum) and press Enter. Several words must **all** appear in the name.                                                                                                                                                                                                                                                                                                                                              |
| **People (&)**        | Choose people; photos must show **all** of them. Only available when face reading is on.                                                                                                                                                                                                                                                                                                                                                      |
| **Camera / Lens**     | Choose a camera or a lens from the suggestions.                                                                                                                                                                                                                                                                                                                                                                                               |
| **Shooting settings** | Shutter speed, ISO, aperture, focal length and flash.                                                                                                                                                                                                                                                                                                                                                                                         |
| **File format**       | File format and type (image, RAW, video).                                                                                                                                                                                                                                                                                                                                                                                                     |
| **Author**            | Choose one or more authors from the suggestions; several included authors must **all** appear in the photo.                                                                                                                                                                                                                                                                                                                                   |
| **Date taken**        | Type a date or range, or use the calendar button.                                                                                                                                                                                                                                                                                                                                                                                             |
| **Location**          | *All*, *Geolocated* or *Not geolocated*.                                                                                                                                                                                                                                                                                                                                                                                                      |
| **Faces**             | Face count (minimum to maximum, when face reading is on) and face-scan status (*Not scanned*, *Scanned*, *To check again*, when face detection is on).                                                                                                                                                                                                                                                                                        |
| **Content analysis**  | *Analysed* or *Not analysed*, when content search is on.                                                                                                                                                                                                                                                                                                                                                                                      |

**Date filter examples** (formats `YYYY`, `YYYYMM`, `YYYYMMDD`, `YYYYMMDDHH`, `YYYYMMDDHHmm`):

- `2024` → the whole year 2024
- `20241225` → 25 December 2024
- `2024-20250630` → from the start of 2024 to the end of 30 June 2025

**Excluding values:** keywords, people, camera, lens, author and format can also be *excluded*: choose **Exclude** before picking the value, or `Alt`+`click` a chip or a keyword. `Ctrl`+`click` adds a value to the filter. On large folders, filters are applied **before** the 50,000-photo display limit, so every matching photo is found.

### Finding duplicates, similar photos and RAW files

Right-click a photo, a selection or a folder > **Find** (or **Find duplicates**). Nothing runs until you start a search, and the grid never changes until you click **Show** on the result.

- **Identical photos:** same image data, whatever the metadata (same file name can also be used as a criterion). **Details…** (**Duplicates: details…**) opens the settings, including whether RAW files are searched.
- **Similar images:** resized, recompressed or lightly edited copies, optionally rotated or mirrored; *strict*, *normal* or *loose* tolerance. Bursts can be ignored, and RAW files can be included or left out.
- **By file name:** groups photos whose names share a key — the whole name, or a part extracted with a regular expression — without reading the files. Can be combined with the identical-data search.
- The search window can compare the chosen photos or folder **against the rest of the library**, not only within the scope.
- **Hashes in the background:** **Settings > Search > Duplicates** shows coverage for exact hashes (pre-pass and full pass) and similarity hashes, the space used, and buttons to compute exact, similarity or both for the whole library (with or without RAW). The same section sets the exact mode (*Pre-pass (headers)* or *Full pass (whole image data)*), the computation speed, whether hashes are computed during content analysis (the option appears only when content search is on) or integrity checks, and whether new photos are hashed automatically in the background. **Delete duplicate hashes** removes the cache without touching photos.
- **Result view:** photos appear in groups. Sort the groups, set the order of the **keep** criteria (resolution, size, rating, date, name, path), then **Select all but the best**. This only selects: deleting is the normal **Delete** (trash and confirmation). Cleanup can never remove every copy: mixed RAW + JPEG groups offer no cleanup, and a group whose best copy is hidden by a filter is not selected. Navigating elsewhere ends the result view. Finished searches stay in **Running tasks** until **Show** or **Dismiss**, even when no duplicate is found, so a short toast cannot make you miss the result.
- **Find the RAW** (image context menu): locates the RAW file of a JPEG using the criteria of **Settings > Search > RAW search** (file name pattern, date and time, camera and lens, shooting settings, where to search from).

### Toolbar search and Content search

The **search box in the top bar** is always available (even when AI Content search is disabled): type text and press `Enter` to find photos matching your **keywords** or **title and description**, with the **View / Library** toggle selecting whether to search the current view or the whole library.

An optional feature (**Settings > Search**, off by default) lets you also analyse photos with a local AI model (SigLIP 2) so you can search them by what they show. Everything runs on your computer, and the search never writes to your photos.

1. In **Settings > Search**, enable it and download the model (about 785 MB), or use **Install from a folder…** in offline mode.
2. Right-click a photo, folder or selection > **Find** > **Analyse content** (or **Analyse the whole library** in the settings). The analysis runs in the background at low priority, pauses while other tasks run, and only re-analyses photos whose pixels changed; photos analysed before a change are shown as *expired* in Statistics. While analysing, it can also compute the similarity hashes used by duplicate searches (Settings > Search > Duplicates). RAW files can be left out, and the analysis can create missing thumbnails. The first analysis of a large library can take a few hours.
3. Use the toolbar search box: describe a scene (e.g. *beach at sunset*) or type a keyword, then press `Enter`. The **View / Library** toggle chooses the search scope and the **Relevance** slider keeps more or fewer results. Results appear in three tiers (**Keywords** → **Title / description** → **Content**), and results can show a match score.
4. Right-click an analysed photo > **Find** > **Similar content** to find photos of the same subject or scene.

**Keyword help.** In the Keywords tab, *Suggestions* lists up to 5 keywords that may suit the selected photo, and **Find photos that may match** on a keyword lists photos that look like those already tagged with it. The keyword filter can include suggested photos (badge **Suggested**). Accepting a suggestion only adds a *pending* keyword: nothing is written until **Write to files**. Rejected suggestions are remembered and not offered again. **Keywords never suggested** (Settings > Search) excludes keywords and their children.

### Map and location

See [section 8](#8-maps-geolocation-and-private-zones). Optional (**Settings > Maps**). The Info panel shows the shooting place on a small map, and **Map** mode shows the photos on a larger one, with a filter on the visible area.

---

## 4. Organizing photos

### Rating, color labels and pick flags

- **Rating:** keys `0`–`5` (`0` removes it), the Selection box, or the stars in fullscreen.
- **Color labels:** keys `6` (red), `7` (yellow), `8` (green), `9` (blue); pressing the same key again removes it. More colors (orange, magenta, grey, black, white) are available in the Selection box and filters.
- **Pick / reject flags:** `Shift`+`P` picks, `Shift`+`X` rejects; pressing the same key again removes the flag. Photos carry a small square on their thumbnail (green: picked, red: rejected, yellow: pending; nothing when unflagged). In the Selection box and the floating bar, a single flag icon shows the current flag by its color (white: none, yellow: pending, green: picked, red: rejected); in the bar it unfolds to let you choose.
  - The choices offered follow the format ranked first under **Settings > Metadata > Reading priority > Pick**: *digiKam* (`digiKam:PickLabel`): none, pending, picked, rejected; *Adobe Lightroom* (`xmpDM:pick`) or *Adobe XMP* (`xmpDM:good`): none, picked, rejected. Whatever the order, all three fields are written.
  - The **Ratings & Colors** filter has a matching *Pick* row (picked, rejected, pending, no flag).
- `Alt` + a rating/color key applies it and moves to the next photo, for fast culling.

**Settings > Metadata > Labels** lets you turn **color labels** and **pick / reject flags** on or off. Pick flags are **off by default**. A turned-off feature is still read from the files but is no longer shown (filters, indicators, buttons) or modified (shortcuts ignored); `Shift`+`P` and `Shift`+`X` then keep their usual meaning. Rescan the collection to load the flags of photos already cataloged.

Ratings, colors and flags are written to your files right away (see [File safety](#6-file-safety)). `Ctrl`+`Z` undoes the latest rating, color, pick flag, lossless rotation, single or batch rename, shooting-date edit, camera/lens/focal-length edit, or preview/fullscreen face-region edit (up to 20 changes back; if a file was modified outside Photoboggan in the meantime, a warning asks before undoing). Press `Ctrl`+`U` to open the **Undo history** window and inspect or undo recent changes step by step.

### Albums

The **Albums** block in the left panel organizes photos without touching files:

- **Virtual folders** organize albums into a tree.
- **Manual albums** are hand-picked photos.
- **Smart albums** are saved filters, updated automatically. Save a smart album's filters with its save icon.
- **Smart albums can be nested** inside a manual or smart album, to filter its content down further. Each child smart albums inherits its parent filters to narrow down the selection.
- Right-click an album for its actions: a manual album offers **Add selection to this album** and **Replace content with selection…**; a smart album offers **Save changes** and **Save current view in this album…** (which also records the current folder and visible map zone). Removing photos from an album never deletes files, and deleting an album never deletes photos.
- Changing a smart album's filters lights its **save icon**; leaving it with unsaved changes asks Save / Discard / Cancel. Adding or removing photos shows an **Undo** toast.
- You can also **drag photos onto a manual album** to add them (no file is moved on disk).

Albums exist only in Photoboggan's database, so back up its data folder if you rely on them. Drag to move or copy them.

### Rotating photos

Context menu, or `Ctrl`+`R` (right) / `Shift`+`R` (left). Rotation is **lossless**: only the orientation tag in the metadata changes, never the pixels, there is no re-compression. Not available for HEIC, HEIF and videos. When using a shared `photo.xmp` sidecar, rotation is safely refused if another file with the same base name in the same folder has a different native EXIF orientation (possible solutions: store the two files in separate folders; rename one of the 2 files so they don't share the sidecar anymore; switch to `photo.ext.xmp` ).

### Compare mode

Press `X` or click **Compare** to view up to 4 photos side by side.

1. Select 2 to 4 photos in the grid.
2. Zoom and pan are **synchronized**. Tick **Desynchronize** to move one photo independently.
3. Click photos in the comparison to sub-select them. Rating, color and deletion apply only to this sub-selection (`A` selects all of them).

### Copy, move, resize, delete

Right-click a photo or selection for the context menu:

| Action                          | Notes                                                                                                                                         |
| ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| **Photo info** (`J`)            | Full metadata inspector (EXIF, XMP, IPTC), read live from the file.                                                                           |
| **Delete** (`Del`)              | Moves to the system trash after confirmation.                                                                                                 |
| **Copy** (`Ctrl`+`C`)           | Copies the files (and optionally their active `.xmp` sidecars) to the clipboard.                                                              |
| **Copy to…** (`C`)              | Copies to a folder you choose.                                                                                                                |
| **Resize…** (`S`)               | Batch resize into new files (see below).                                                                                                      |
| **Edit metadata**               | **Dates…**: set, shift, initialize from file dates, or adjust timezone of shooting dates (see [Section 5](#editing-shooting-dates-and-timezones)). **Camera…**, **Lens…**, **Focal length…**: edit gear metadata (see [Section 5](#editing-camera-lens-and-focal-length)). |
| **Rename…** (`F2`)              | One photo: its new name. Several photos: batch rename (see below).                                                                            |
| **Show in file explorer** (`E`) |                                                                                                                                               |
| **Open with** (`O`)             | Programs of **Settings > Open with** for the file type (rendered images, RAW, videos), in your order, or **Choose…**. `O` uses the first one. |

You can also **drag** photos onto a folder in the tree: `Shift`+drag to **move**, `Ctrl`+drag to **copy**; dropping without a modifier asks whether to copy or move, and `Esc` cancels the drag. The destination must be inside one of your library folders. When photos are copied or moved, their `.xmp` sidecar file goes with them. When a copy meets an existing file of the same name, a dialog lists the conflicts (with sizes and dates) and lets you **Replace**, **Skip** or **Rename** (default: `photo (1).jpg`) each one.

Right-click a folder for **Rescan folder data**, **Integrity check**, **New subfolder…**, **Rename folder…**, **Open in file explorer**, and **Delete folder…** (subfolders only). A folder scan or rescan can be **paused** and resumed from the **Running tasks** window; interrupted scans stay paused and can be resumed at the next launch.

**Resize:** choose the longest side (px) or a percentage (never enlarges), JPEG/PNG output, quality, whether to keep metadata (JPEG only; disabled in XMP sidecar-only mode) and whether to drop the rating/color/flag marks, a destination folder (with an optional relative sub-folder hierarchy mirroring your library), a filename suffix, and what to do about conflicts. The destination is remembered: the **Last destination** button restores it. Resizing creates **new files** and can never overwrite the original photo: with no suffix you must pick another destination folder. If the new name already belongs to a different existing file, you choose *Replace*, *Increment name* or *Skip* (*Replace* sends the existing file to the trash first). JPEG outputs keep the metadata (when asked) and the color profile; PNG outputs keep only the color profile. If **Copy XMP sidecars when resizing** is enabled in **Settings > Metadata > XMP Sidecar**, active `.xmp` sidecars are copied alongside the resized outputs with `tiff:Orientation` reset to `1`, rotated face regions, and marks kept or stripped according to your selection. Videos are ignored. You can also open this window by right-clicking the **Dimensions** row in the Info tab.

**Batch rename:** select several photos and press `F2` (or right-click > **Rename…**, including on the **File** row in the Info tab). Build a *recipe* of steps that are applied in order to each file name (the extension is kept): **Start blank** (erases the current name so the recipe starts from nothing; added once, always first), **Replace text** (case-sensitive, optionally only the n-th occurrence), **Insert text** (at a position counted from the start or the end of the name) and **Delete characters** (at least one character must remain). The texts can contain variables, for example `{filename}` (original name), `{date_taken(YYYYMMDD_hhmmss;nodate)}` (date taken, written with the ISO 8601 symbols `YYYY MM DD hh mm ss`; the second value is used when the photo has no date), `{camera}`, `{lens}`, `{counter(3;1)}` (number in grid order, 3 digits, starting at 1) and `{author(initials)}` (`Jean-Pierre Dupont` gives `JpD`); the `?` buttons list every option, and `\` cancels the effect of the next character. The preview shows every new name, page by page, and nothing happens until you click **Rename**. Recipes can be saved and reused. A photo whose new name would be the same as another one (case ignored) or as an existing file is **left unchanged**, and listed at the end (the rest of the batch goes on); `.xmp` sidecars follow their photo. From 20 photos it runs as a background task you can stop. `Ctrl`+`Z` undoes the whole batch, including the part already done if you stopped it.

> **Deleting:** files go to the trash, so they can be restored. On USB drives and network locations Windows has no trash: Photoboggan warns you that deletion is then **permanent**. If moving a file to the trash fails, the deletion is refused and reported — it is never silently made permanent. Deleting a photo also sends its `.xmp` sidecar to the trash (a shared `photo.xmp` is kept while another image still uses it). Deleting a folder also removes files Photoboggan does not manage; it lists them before you confirm. Folder deletion is **refused** while a [private-photos set](#9-private-photos) is active, so hidden photos cannot be trashed unseen.

### Importing from an SD card or folder

Photoboggan can copy photos from a memory card, a USB drive or any folder into a folder it already tracks. The source is never modified, renamed or deleted; only the copies inside your library are indexed.

**Opening the import view**

- **Automatically:** with **Settings > Storage > Import > Automatically detect connected photo media** on (default), a card containing a known photo folder (`DCIM`, `PRIVATE/M4ROOT`, `MP_ROOT`, `AVCHD` by default) shows an **Import** button in the toolbar with a badge. A notification offers **Import** or **Don't suggest**; **Open import view automatically on detection** skips the notification.
- **Manually:** **Import photos…** in the Folders title menu (and the All photos menu), or right-click a library folder > **Import photos here…** to preselect the destination.

**Import view**

- **Source:** choose a detected card or **Choose…** another folder. The tree shows its folders; **Subfolders** and **Hide empty folders** control the tree, and the type chips (RAW / Raster / Videos) and date filter narrow the files. **Since last import** fills the date filter from the previous import from that card.
- **Selection:** **All**, **New** (files not yet imported), **Recent** (files taken since the last import) or **None**. In **List** view, click column headers to sort (`Ctrl`+click for multi-column sorting up to 9 levels; right-click a header for **Clear sort**) and use the toolbar button for grouping (*none*, *by day*, *month* or *folder*); in **Thumbnails** view, the toolbar button sets both sorting and grouping. Both views share the preview pane.
- **Destination:** must be inside one of your library folders. Use **Recent** or **Favorites** for quick access. Free space is checked, and a warning appears if the destination is covered by a private-photos set.
- **Subfolders:** *None*, a *Custom* name, `YYYY-MM-DD`, `YYYY / YYYY-MM-DD`, `YYYY / MM` or `YYYY-MM-DD_Name`; **Split by file type** adds separate RAW / Raster / Videos subfolders. A preview shows the target path.
- **If file already exists:** **Skip**, **Rename automatically** or **Ask**.
- **Recipes:** save the subfolder / collision / post-task setup and recall it later.
- **After copy:** optionally chain **Batch rename** (with a saved recipe), **Integrity check (generates thumbnails)**, **Face detection & recognition**, **Compute duplicate hashes**, and **Content analysis** (when enabled). They run in that order after the copy.
- Click **Import**. Files are copied in chronological order; the import report lists skipped files (already existing), copy errors and integrity issues. The card can then be ejected with **Eject**.

**Settings > Storage > Import** also sets the marker paths used to recognize a photo card, the device filtering mode (*All except excluded (blacklist)* / *Only allowed (whitelist)*), and whether the import history is kept for 30 days only. **Manage devices & history…** changes a card's policy, purges old entries or clears the history. Clearing history makes Photoboggan forget which files were already imported.

### Integrity check

Right-click a folder > **Integrity check** tries to decode each file and reports suspicious ones (truncated or damaged). It also builds missing thumbnails. If **Compute hashes during integrity checks** is enabled in **Settings > Search > Duplicates**, it fills similarity hashes and full exact hashes (pre-pass for RAW) while files are already decoded. It takes no action on the files: the report lets you show them in your file manager and export the list.

It checks JPEG, PNG, WebP, HEIC/HEIF and RAW previews. It does **not** check videos, GIF, BMP or AVIF, and it cannot detect every kind of damage. A clean report is not a guarantee.

---

## 5. Keywords, titles, author and metadata

### Keywords tab

Keywords are **hierarchical** (for example `Places / France / Paris`). Select photos, then in the **Keywords** tab:

- Tick a keyword's box in the tree to assign or remove it (`Shift`+click also includes its parents). Or type in **Add a keyword…** and press `Enter` to pick an existing keyword from the suggestions.
- Right-click a keyword to create a child, rename or delete it. This is how new keywords are created. Deleting or renaming a keyword updates every photo that carries it.
- The suggestion list sorts the shortest matches first, then your most frequently used keywords.
- Batch editing is safe: a keyword you do not touch on a photo is never removed from it.
- **Unify** gives every selected photo all keywords that at least one of them has.
- **Discard changes** reverts to the saved state.
- The tree switches between **All keywords** and **Assigned keywords** with `Ctrl`+`K`.
- `K` opens the Keywords tab; `Alt`+`K` puts the cursor in **Add a keyword…**, `Alt`+`D` in the title field and `Shift`+`K` in the keyword filter.

Names cannot contain `/`, `|` or `,`. Other characters (accents, non-Latin scripts) are fine.

### Title, description, author and rights

The **Description** tab holds a **Title**, a **Description** and five **author and rights** fields: **Author**, **Copyright notice**, **Credit**, **Usage terms** and **Author e-mail**.

- Several authors are typed separated by `;` (e.g. `Jean Dupont; Marie Martin`).
- With several photos selected, a field showing *Multiple values* is replaced on all photos when you type; a field you never touch is never written.
- Copyright and usage terms are small text areas that grow to three lines, but always hold a single-line value.
- The **Author and rights presets** line under the fields: pick a preset to fill all five fields at once, create a new one, or save your changes back to the selected preset with the floppy button (it turns amber when the fields differ from the preset). Presets are managed in their own window.
- The **Info** tab has a foldable **Author and rights** section showing the same data; clicking a row opens the Description tab with the cursor in the matching field.

Only the default text of title and description is written; translated variants already in a file are left alone unless you empty the default text.

### Editing shooting dates and timezones

Right-click one or more photos and choose **Edit metadata** > **Dates…** (or right-click the **Date taken** row in the **Info** tab > **Edit date taken…**) to open the date editor. Four modes are available:

- **Set date:** assign a fixed date and time, optionally **keeping existing times** (when active, the set time and **increment between photos** only apply to photos without a recorded time) and choosing whether to keep, set, or clear the timezone offset.
- **Shift:** shift dates forward or backward (`+` / `−` years, months, days, hours, minutes, seconds), or switch to **From a reference photo** to pick one photo, enter its true date and time, and apply the computed offset to the whole selection. You can also keep, shift, or set the timezone offset.
- **From file:** copy the OS file modification or creation date (by default limited to **only photos without shooting date**), with optional timezone handling.
- **Timezone:** set or clear the UTC offset (`±HH:MM`, or **Local**), choosing either **Keep displayed time** or **Adjust displayed time (UTC)** (which converts the local clock time to preserve the UTC instant, using an assumed source timezone for photos without one).

Under **Also update dates**, you can also propagate changes to **Digitization**, **EXIF modification**, and **OS modification** dates (these choices are remembered). A paginated **before → after** preview shows every change, whether it writes inside the file or to a `.xmp` sidecar, and flags any shared-sidecar conflict before you click **Apply**. Changes are undoable with `Ctrl`+`Z`.

### Editing camera, lens and focal length

Right-click one or more photos and choose **Edit metadata** > **Camera…**, **Lens…** or **Focal length…** (or right-click the matching row in the **Info** tab) to edit the camera (manufacturer and model), the lens, or the focal length on one photo or a whole batch.

- Values already present in your collection are suggested as you type; picking a camera model can also fill its manufacturer. The fields stay freely editable.
- With a mixed selection, a field showing *Multiple values* is left untouched unless you change it; untouched fields are never written.
- **Only files without a camera / lens / focal length** (on by default) leaves photos that already have a value unchanged; clear it to overwrite them.
- **Focal length** is entered in millimetres, for example `50` or `24.5` (the `mm` suffix is optional). Clearing a value removes it; on RAW files, or in XMP sidecar-only mode, this removes the XMP override and restores the original EXIF value when the file has one.
- A paginated **before → after** preview lists every file as *update*, *unchanged*, *skipped* or *conflict*. Files sharing the same `photo.xmp` sidecar must receive the same value, otherwise the edit is refused for that group.
- Changes are written when you click **Apply**; from 20 photos the write runs as a background task. `Ctrl`+`Z` undoes the edit.

### Writing changes to files

Ratings and colors are saved immediately, and the **Camera**, **Lens** and **Focal length** windows write when you click **Apply**. **Keywords, titles, descriptions, author and rights fields, and faces wait** until you click **Write to files** (or press `Ctrl`+`Enter`; `Enter` in the empty **Add a keyword…** field also writes). If you change the selection or quit with unsaved changes, Photoboggan asks what to do. In **Settings > Metadata** you can tick **Automatically apply pending changes** to write them automatically instead.

Large keyword changes (20 photos or more) run as a background task.

### Where metadata goes

By default (embedded mode):

| File type                                  | Where it is stored                                                                     |
| ------------------------------------------ | -------------------------------------------------------------------------------------- |
| **JPEG**                                   | Inside the file (XMP, IPTC and some EXIF fields).                                      |
| **HEIC / HEIF**                            | Inside the file when its structure allows it safely; otherwise in a sidecar.           |
| **RAW, PNG, WebP, GIF, BMP, AVIF, videos** | In a **sidecar** file, `photo.ext.xmp` (or `photo.xmp`, per your Sidecar naming setting) next to the photo. |

If **Write to XMP sidecars only** is enabled in **Settings > Metadata > XMP Sidecar**, **all formats** (including JPEG and HEIC/HEIF) are written exclusively to `.xmp` sidecars and original image files are never modified. On the first write to a JPEG or HEIC that does not have a sidecar yet, Photoboggan seeds the new `.xmp` from its embedded XMP and your configured reading priority (without duplicating camera EXIF or EXIF GPS). When an `.xmp` sidecar exists in this mode, it is authoritative for all editable fields; when no sidecar exists yet, your normal reading priority still applies. Rescan the collection after changing this setting to refresh existing photos.

Photoboggan understands the main keyword conventions: digiKam, Lightroom, Media Pro, Microsoft Photo, ACDSee, plus flat lists (Dublin Core, IPTC, Windows). It writes all of them so other programs agree. When reading, one source wins, in the order set under **Settings > Metadata > Reading priority** (default: digiKam, Lightroom, Media Pro, Microsoft, ACDSee). The author and rights fields have their own reading priority. A new order applies to files read afterwards, so rescan to apply it.

Ratings and color labels use the standard XMP fields (plus Microsoft and ACDSee equivalents), which digiKam and Lightroom read. Pick flags use `digiKam:PickLabel` (0 none, 1 rejected, 2 pending, 3 picked), `xmpDM:pick` (-1 rejected, 0 none, 1 picked, as written by Lightroom) and `xmpDM:good` (true / false). When reading, the first of these present in the **Pick** reading priority wins; a value of 0 counts as an answer ("no flag"), only an absent field passes to the next one.

**Sidecar naming & safety:** under **Settings > Metadata > XMP Sidecar**, choose between **`photo.ext.xmp`** (default, one sidecar per file extension) and **`photo.xmp`** (shared across files with the same base name, such as a RAW + JPEG pair, for Capture One / Lightroom compatibility). If only the other naming format exists on disk, Photoboggan reads it and migrates to your chosen format on the next write (optionally moving an unshared old sidecar to the OS trash). When moving or deleting one file of a pair sharing `photo.xmp`, the shared sidecar is copied or kept for the remaining file.

### Changes made outside Photoboggan

Photoboggan notices new, modified or deleted files — as well as externally edited, rotated or deleted `.xmp` sidecars — when it starts and when you return to its window, using file size and modification dates. Use **Rescan folder data** (folder menu) or **Rescan all collection** (Settings) to force a full re-read, for instance after changing the reading priority or enabling sidecar-only mode.

---

## 6. File safety

**Your folders are the source of truth.** Photoboggan keeps only a cache (thumbnails and a small database, see [Settings](#11-settings)) and never needs your photos to be moved or imported.

### Read-only operations

Browsing, filtering, sorting, thumbnails, previews, Compare, the Info tab's display and quick-filter clicks, Integrity check, face detection, content analysis, statistics do **not** modify your files. File-modifying actions (rename, resize, date or gear metadata) are started from context menus or keyboard shortcuts, listed below. Thumbnails and the database live in a separate data folder.

### Operations that modify or create files

| Operation                                                                 | Effect                                                                 |
| ------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| Rating, color, pick flag, keywords, title, description, author and rights, camera, lens and focal length | Changes metadata only (inside the file or its sidecar).                |
| Edit date (**Edit metadata > Dates…**)                                    | Changes shooting date/time and timezone metadata (and optionally OS file modification date). |
| Writing faces / **Erase face data…**                                      | Changes face-region metadata (and keywords set by face recognition).   |
| Rotating                                                                  | Changes metadata only                                                  |
| Move, Copy to…, drag and drop                                             | Moves or copies files (and their sidecars).                            |
| Rename, batch rename                                                      | Renames files (and their sidecars); never overwrites an existing file. |
| Resize                                                                    | Creates new files; it cannot replace the original files.               |
| Delete                                                                    | Trash (or permanent on drives without one).                            |
| New subfolder                                                             | Creates a folder.                                                      |

### How metadata writing protects your files

- **Pixels are never touched.** Only metadata is changed; image data is copied unchanged.
- **Write to a temporary file, then replace.** ExifTool writes a temporary copy and replaces the original only once the write succeeded. A failure leaves the original in place, and the leftover temporary file is cleaned up.
- **No fallback.** If a write fails, you get an error naming the file ("The file was not modified"); it is never shown as a success. If ExifTool cannot be found, writing is refused rather than switching method silently.
- **Image data preserved.** Only the metadata is rebuilt; the image data itself is copied unchanged (the file container may be restructured around it).
- **HEIC / HEIF:** the result is verified before the original is replaced; if it cannot be done safely, a sidecar is used instead.
- **After a write, the file is read back** and the app shows what the file really contains.
- **ExifTool failure recovery.** On some drives (FAT32 / exFAT, network shares) ExifTool can delete the original before its final rename fails. Photoboggan then restores the original from the temporary file when it can; if the state is unclear it **keeps the temporary file** (`<file>_exiftool_tmp`) and warns you, so you can recover it by hand. Recoveries are logged in the `logs/` folder of your data directory (`write-recovery_*.log`); sidecar naming conflicts are logged there too (`sidecar-conflicts_*.log`).

### Precautions

> **Keep backups.** Photoboggan limits risk but cannot guarantee that no software, disk or power failure ever damages a file. A write rewrites the whole file, so a crash at the wrong moment, a full disk, or a faulty drive can still cause trouble. Never rely on a single copy.

- Do not edit the same files in another program while Photoboggan is writing to them.
- Do not quit during a metadata write if you can avoid it (the app asks you to confirm).
- Writing needs free space for a temporary copy of the file, on the same drive.
- Read-only files, or files on locked or disconnected drives, cannot be written to; the error is reported.
- **Copying and moving** use the operating system's standard file copy. By default, copies rename conflicts (`photo (1).jpg`), and only overwrite if you explicitly choose **Replace** in the conflict dialog (sending the previous file to the OS trash first). Moving within a drive is a simple rename. Moving **across drives** copies first, then (by default) compares the copy with the original using a SHA-256 checksum, and deletes the original only if they match; otherwise the copy is discarded and the original stays. This verification re-reads both files and can be turned off in **Settings > Storage** for faster moves. The copy may be read back from the system cache rather than the disk, so this is a strong check, not an absolute proof: keep backups. Plain **Copy to…** is not checksummed.
- The integrity check is a **helper, not a proof** of file health (see above).
- **Removing a folder from the library** (Settings > General) only stops tracking it: no file is deleted, and its photos simply leave the catalogue.
- **Everything stays local.** No photo or metadata is sent anywhere. The only network uses are the optional downloads of the face-recognition and content-search models, the optional update check, online map tiles, place search (Nominatim), and offline/private map zone & style downloads; **Offline mode** disables all of them.
- Deleting a folder can include files Photoboggan does not manage; in that case photoboggan displays a warning and confirmation list.

---

## 7. People and face recognition

Photoboggan can read face areas already stored by other software, and can detect and recognize faces itself. Everything runs on your computer.

### Reading existing faces

**Settings > Faces > Read face data** (enabled **by default**) reads face regions written by digiKam, Lightroom, Windows Photos, and ACDSee. This enables the **People** list in the left panel, the **People (&)** filter and face frames in preview and fullscreen (`V` cycles: on hover, always, hidden). Nothing is written. If you turn it back on after disabling it, rescan the collection to read faces of photos already scanned.

### Detecting and recognizing faces

Face detection is done through Yunet model, recognition with SFace model. A person can hold several reference faces (centroids), so recognition keeps working as faces change with age.

1. In **Settings > Faces**, tick **Enable face detection and recognition**.
2. Click **Download** to get the model (about 56 MB on Windows) from github, it will be stored in your chosen data folder, as set in Settings / Storage screen. Offline? Use **Offline mode** and **Install from a folder…** with the files listed under *Installing without Internet*.
3. Right-click a folder or a selection > **Faces** > **Detect and recognize faces (unscanned photos)** or **(all photos)**, then **Start**.

RAW files are scanned only if **Scan RAW files (embedded preview)** is ticked. Detection uses the cached thumbnails (512 px minimum, so the thumbnail cache cannot be set lower, and higher is better).

### Detection and Recognition tuning

The detection and recognition thresholds in **Settings > Faces** have sensible hints next to each field; defaults are provisional, so adjust them if you get too many false faces or suggestions. Changing a threshold reclassifies existing faces without a new scan, so slowly adjust and check the effects.

### Reviewing faces

Open the **People** view (top bar) for one tile per person (tile size adjustable; the sidebar People list can be sorted by name or by photo count), then **Review faces** to open the faces view. Each face has a status (filter them at the top):

| Status            | Meaning                                                                                                                            |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| **Confirmed**     | You confirmed the person. Confirmed faces improve recognition immediately, so more suggestions can appear.                         |
| **Automatic**     | Attributed automatically (high similarity) in database but confirmation is still needed to write to files and update the face data |
| **To confirm**    | Suggested person, needs your approval.                                                                                             |
| **Unknown faces** | Not recognized; name them yourself. **Group unknown** clusters similar ones.                                                       |
| **Ignored**       | A real face you don't care about (e.g. a stranger in a crowd).                                                                     |
| **Not faces**     | False detection (pattern, statue…). Never offered again.                                                                           |
| **Filtered**      | Below the detection thresholds.                                                                                                    |

Suggested faces are sorted by person and by decreasing probability, so focus more toward the end.

**Only confirmed faces are written to files.**

A photo preview panel keeps the faces in their context while you review. Select faces thumbnails and use the bottom bar or keyboard :

- **Confirm** (`Enter`) to confirm the recognized suggestion

- **Name…** (or just type a letter),

- **Unknown** (`-`) — recognition will no longer propose a person for that face,

- **Ignore** (`/`),

- **Not a face** (`Del`),

- **Profile** (use as the person's cover picture).

`Ctrl`+`A` selects all, `Esc` clears, and `Ctrl`+`Z` undoes the last face action.

You can also filter faces by **origin** (*Detected*, *Imported*, *Manual*) and sort within groups by **Grid** order or similarity **Score**. If face crops look blurry because the face is small in the cached thumbnail, enable **Settings > Faces > Re-render blurry faces below** (`64`, `96`, or `120 px`) to re-crop them directly from the original JPEG, RAW embedded preview, or HEIC in memory (RAM cache only, zero disk writes).

In **both preview and fullscreen**, you can draw a manual face area with `Shift`+drag (or press `Alt`+`V` to draw without holding `Shift`), right-click an area to name or delete it, and use the context menu's **Faces** submenu to toggle *Ignored* or *Not a face* areas.

Right-click a person to rename, set an alias (display only, never written), hide, merge into another person (undoable), or delete. When a person is linked to a keyword, renaming goes through the keyword; conflicts between people and keywords are reported for you to resolve. **People without faces > Clean up…** (Settings > Faces) removes people who no longer have any face.

### Saving faces

- In **Faces review**, faces and names are batched and written to your files when you click **Write to files** (`Ctrl`+`Enter`); the button shows how many photos are waiting.
- Outside Faces review, edits made directly on **Preview or Fullscreen face overlays** are written to the file automatically when you leave the photo (undoable with `Ctrl`+`Z`).

Naming a new person also creates a keyword for them (under the root set in **Keyword root for new people**, for example `#CONTACTS`). The keyword appears in the keyword tree once the face is written.

---

## 8. Maps, geolocation and private zones

### Interactive Map

Click **Map** in the top toolbar to view photo coordinates plotted over an interactive vector map (light and dark styles are bundled).

- **Assign Location:** Select photos in the grid, hold Shift, and drag them onto the target spot on the map (or right-click the map and select *Place selection here*). The map shows up to 500 photos at once.
- **Filter by Map Area:** Click **This zone** (in the *All / This zone* switch) to filter the thumbnail grid to images located within the current map viewport.
- **Place search** (when online): type a place name in the map's search box and press `Enter` to jump there (up to 6 results). Disabled in offline mode.

### Geolocation

- **Erase geolocation** / **Restore geolocation** (context menu) remove or put back GPS data; the removed values are kept in the catalogue so they can be restored. Erasing is **refused** for photos whose GPS sits in EXIF and whose metadata is written through a sidecar (RAW, PNG, WebP…, or JPEG/HEIC when **Write to XMP sidecars only** is enabled): ExifTool then only writes the `.xmp` sidecar, so the original EXIF GPS would remain.
- Geotagging with the map is written with **Write to files**, like other metadata. Positions stay pending until then; leaving the map mode with unwritten positions asks Write / Discard / Cancel.

### Private zones and downloaded zones

Online map providers can log coordinate requests when fetching map tiles. Photoboggan solves this through **private zones**, managed with the padlock in the Location group or in **Settings > Maps**:

- You can define a sensitive area (such as your home, workplace, or private property) by drawing a **Circle** (drag from the centre) or a **Polygon** (one click per vertex, double-click or `Enter` to close, `Backspace` to remove the last vertex).
- Photoboggan downloads the vector map tiles for this specific area and saves them locally in an isolated `.mbtiles` container. Choose the detail level (*City*, *Neighbourhood*, *Streets*); a download is limited to 3,000 tiles / 50 MB. A zone stopped early is marked *incomplete* and its map stays blank where tiles are missing — the previous file is kept until a new download completes.
- Whenever a photo located inside a private zone is viewed, **Photoboggan strictly blocks any outgoing network requests**. Tiles are loaded solely from your local disk, and the map never falls back to the remote provider there.
- You can also import pre-downloaded `.mbtiles` packages for complete offline field use.
- Each zone can be switched between **private** and plain **offline cache**: any downloaded zone serves its tiles locally, so the provider never sees repeated tile requests when you browse the same area; a non-private zone may complete missing tiles from the provider, a private one never does.

Nothing is sent in **Offline mode**.

---

## 9. Private photos

Photoboggan can **hide sensitive photos across the whole app** — grid, photo counts, folder tree, albums, People and faces views, duplicate searches — **without modifying or moving any file on disk**. Scans, metadata writes and thumbnails still work normally on hidden photos.

### Privacy sets

You define named **privacy sets** in **Settings > Misc > Private photos**. Each set combines three kinds of criteria, and a photo is hidden as soon as it matches **at least one criterion of any active set**:

- **Folder path part**: matches the folder portion of the photo's path (the file name is never considered). A complete part must match a whole folder segment; a partial part (written `~text`) matches any part of the folder path.
- **Keyword**: any photo carrying that keyword is hidden.
- **Date range**: inclusive range such as `2024`, `202406-202408` or full dates. Dated photos are compared by date taken; undated photos by their **file creation date** on disk (falling back to **file modification date** if unavailable).

An empty set hides nothing.

### Toggling and the shield

- When the feature is enabled, a **shield** appears in the Filters panel header: it turns green when sets are active, and its menu lets you switch sets on and off (or turn everything off) without opening the Settings.
- **Lock the shield** (Settings > Misc) prevents quick toggling outside the Settings: the sets can then only be changed there, and the shield tooltip says so.
- Active sets are restored at the next launch **before** anything is displayed, so hidden photos are never exposed.

### Safety

- Hidden photos are excluded from counts everywhere (grid, folder tree, albums, people), so nothing betrays their existence. The [Statistics](#10-collection-statistics) window is the exception: it currently counts the whole catalogue.
- **Folder deletion is refused while any set is active**, so photos hidden inside a folder can never be trashed unseen. Deactivate your sets first if you really want to delete the folder.
- Files, sidecars and thumbnails of hidden photos are never touched.

---

## 10. Collection statistics

A read-only window (chart icon in Settings, next to the shortcut guide) summarises your library. Nothing is ever written.

**Filters** (combined, all optional): camera, root folder, file format, and a **period** (last month, last year, all time, or two custom dates). The time chart's granularity (day, week, month, year, decade) adapts to the period, or can be chosen by hand.

**Blocks shown, in order:**

1. Number of photos and total size.
2. Time chart of photos taken.
3. Top 5 cameras and top 5 lenses.
4. Photos and size per file extension (two stacked bars: **By number** and **By size**).
5. Photos per rating, per color label and per pick flag (the latter two only if enabled in Settings).
6. The 15 most used keywords (with an **All / Leaves only** switch) and, beside it when face detection is on, **People and faces** (distinct people, total faces, top 5 people).
7. Distribution by shooting setting — focal length, aperture, shutter speed or ISO — with a selector.
8. **Geolocated vs. not geolocated**, **Content analysis** (analysed, expired to re-analyse, not analysed — when content search is on), and **Duplicate hashes** (exact pre-pass, exact full pass, and similarity hashes, with up-to-date, expired, and not-computed counts; videos and unsupported files excluded).

A note under each list says how many of the counted photos carry the information. *Expired* means the photo's pixels changed since the analysis or hash was computed; it will be redone on the next run.

> **Note:** statistics currently count the whole catalogue, including photos hidden by active [privacy sets](#9-private-photos).

---

## 11. Settings

Open with the gear icon. Use the **header search box** (`Ctrl`+`F`, `Esc` to clear) to search settings live across every tab (including disabled features, with per-tab match counts and direct jump links). The keyboard icon shows the shortcut guide; the chart icon opens the [statistics](#10-collection-statistics); the *i* icon shows the version and links.

| Tab              | Main options                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **General**      | **Language** choice; <br/>**First-time setup wizard** > **Relaunch**;<br/>**At startup, show** all photos or last folder<br/>**Offline mode** (never connect to the Internet)<br/>**Check for updates** (at startup, at most once a day; GitHub then receives your IP address and version number), **Include pre-releases (beta versions)**, **Check now** (works even when automatic checks are off)<br/>**Library**:<br/> - **+ Add folder**, remove folders, drag or use arrows to reorder root folders,<br/> - **Rescan all collection** re-reads every file; it can be long. It also cleans up orphan thumbnails.                                                                                                                                                                                                                                                                                                                                                                                             |
| **Storage**      | **Storage location** (database, thumbnails, previews, models, zones, logs; moving it moves the files; a fast SSD is best);<br/>**Verify moves between drives** (checksum): on by default, see [File safety](#6-file-safety);<br/>**Thumbnail cache**: **Max resolution** (512, 768 or 1024 px; changing it deletes thumbnails, which are rebuilt as you browse), **Thumbnail quality** (high doubles the size of new thumbnails on disk), **Use thumbnails as fast fullscreen preload** (off by default), **Remove orphan thumbnails**;<br/>**Import**: automatically detect connected photo media, open the import view automatically, photo media markers, device filtering mode, 30-day history, **Manage devices & history…** (see [Importing from an SD card or folder](#importing-from-an-sd-card-or-folder)).                                                                                                                                                                                                              |
| **Applications** | **Open with** programs shown in the context menu.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| **Metadata**     | ExifTool location;<br/>**Labels**: use color labels, use pick / reject flags (off by default), **Include children with their parents in keywords filters** (on by default);<br/>**Automatically apply pending changes**;<br/>**XMP Sidecar**: write to XMP sidecars only, sidecar naming (`photo.ext.xmp` or `photo.xmp`), move old sidecar to trash after migration, include `.xmp` sidecars when copying to clipboard, copy `.xmp` sidecars when resizing;<br/>**Reading priority** per metadata type (drag to reorder), including date taken, camera, lens, focal length and the author and rights fields.                                                                                                                                                                                                                                                                                                                                                                                                         |
| **Maps**         | Show the map, default zoom, **Map style** (download style with each zone download, back to original style), offline / downloaded / private zones. *(Geolocation thumbnail badge is in **Display**; place search works automatically when online.)*                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| **Faces**        | Face reading (on by default), detection, model, thresholds, **Re-render blurry faces below** (RAM re-crop), clean up people without faces (see [section 7](#7-people-and-face-recognition)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| **Search**       | **RAW search** (Find-the-RAW criteria); **Duplicates**: coverage, exact mode, compute exact / similarity / both, speed, hashes during content analysis or integrity checks, automatic hashing of new photos, delete hashes (see [Finding duplicates](#finding-duplicates-similar-photos-and-raw-files)); content search: model, analysis options, search and keyword suggestion options, delete analysis data (see [Content search](#content-search)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| **Misc**         | Slideshow, albums, **Private photos** (see [section 9](#9-private-photos)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |

**ExifTool:** Photoboggan uses ExifTool (bundled with Photoboggan; on Linux it needs `perl`) to write metadata (XMP, IPTC, and Windows/EXIF fields on JPEGs such as Windows keywords, title and comment fields). Rescan after changing reading priorities.

**Moving the data location** copies everything (database, thumbnails, previews, models, map zones, logs) and removes the old folder only once the copy succeeded; it is refused while tasks are running.

**What a rescan cannot rebuild:** the photo index, thumbnails and previews are derived from your files and can always be rebuilt. But the data folder also holds things that exist nowhere else: **albums** (manual content and smart criteria), **private zone definitions**, **erased-GPS backups**, **author presets**, **saved rename recipes**, **saved import recipes**, **import device policies and history**, **rejected content-search keyword suggestions**, **persons** (aliases, hidden flag, keyword links, merge history) and face assignments not yet written to files, and **unused keyword tree nodes**. Back up the data folder if you rely on them.

**Updates:** when an update check finds a new release (automatic, or through **Check now**), a persistent notification (with the photoboggan logo) announces it and offers **Details**; it stays until you close it or choose **Ignore this version**. **Check now** in Settings works even when automatic checks are off. The download is verified against the **SHA-256 digest published with the release** — checked while downloading and again before launching. On Windows the installer is launched from within the app (which then closes); on Linux your file manager opens on the downloaded file so you can install it yourself. You can opt into **pre-releases (beta versions)**; if you run a beta but leave that option off, only stable releases are offered. Disabled in offline mode.

Display & appearance options (theme, text size, font, layout) are in **Display**, opened from the top bar.

---

## 12. Keyboard shortcuts

Many shortcuts are available to quickly adjust the interface and to rate/sort photos.
Press `G` for the full searchable in-app guide. Notable ones:

- UI toggles: `N`: Library/Navigation panel; `P`: preview panel; `M`: Map mode; `L`: List panel; `I`, `D`, `K`: Info, Description, Keywords panels; `B`: chronological timeline scrollbar; `H`: histogram & clippings; `T`: toolbar auto-hide; `F11`: immersive mode.
- Viewer & faces: `F`: fullscreen; `X`: compare mode; `J`: full Photo info inspector; `V`: face frames; `Alt`+`V`: draw a face region (without holding `Shift`); `D` info overlay and `R` rating bar in fullscreen; hold `Z` for instant 1:1 zoom under the cursor.
- Metadata & navigation: `Ctrl`+`I` Info selection/active toggle; `Ctrl`+`K` Keywords all/assigned; `Shift`+`K` keyword filter; `Alt`+`K` add keyword; `Alt`+`D` edit title; `Ctrl`+`Enter` write pending changes; `Ctrl`+`F` search settings (in Settings) or filter people (in People view); `Alt`+`PageUp` / `Alt`+`PageDown` change page in 50,000+ views.
- Actions & undo: `Ctrl`+`Z` undo; `Ctrl`+`U` undo history; `F10` slideshow; `F2` rename; `S` resize; `C` copy to…; `E` show in file explorer; `O` open with.

---

## 13. Troubleshooting

| Problem                                                           | What to try                                                                                                                                                                                                                                                                                |
| ----------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **A photo shows no thumbnail**                                    | Wait for the scan to finish (see **Running tasks**). Run **Integrity check** on the folder to rebuild missing thumbnails and find damaged files. Videos need a codec (Windows) or `ffmpeg`.                                                                                                |
| **Thumbnails appear slowly in the grid**                          | When first displaying photos, they have to be fully read and decoded to generate a thumbnail. It takes time depending on the drive's performance. After that, thumbnails are cached on disk, and provided you use a SSD, they should appear instantly.                                     |
| **New or edited files don't appear**                              | Switch away and back to the window, or use **Rescan folder data**.                                                                                                                                                                                                                         |
| **Photos seem to have disappeared**                               | Check the **shield** in the Filters header: an active [private-photos set](#9-private-photos) hides photos everywhere (counts included). It can only be changed in Settings if the shield is locked.                                                                                       |
| **Folder deletion is refused**                                    | A private-photos set is active; deactivate it first (see above).                                                                                                                                                                                                                           |
| **"ExifTool not found" / metadata won't write**                   | Check **Settings > Metadata**. On Linux, install `perl`.                                                                                                                                                                                                                                   |
| **My raw ratings and labels don't appear in Capture One**         | By default, photoboggan uses `photo.ext.xmp` (e.g. `.ARW.xmp`) to avoid collisions between formats of the same photo, whereas Capture One expects `photo.xmp`. Switch **Sidecar naming** to `photo.xmp` in **Settings > Metadata > XMP Sidecar** (and optionally rescan or write a change to migrate). |
| **A write failed**                                                | The error names the file, which was not modified. Check that it is not read-only, open in another program, or on a disconnected drive; then retry.                                                                                                                                         |
| **I may have lost a file after a crash during an exiftool write** | If computer or exiftool crashed during a metadata write, it is possible that a file was left in a temporary form. Look for a file with "_exiftool_tmp" in its name including the extension. Those files are also detected when scanning folders.                                           |
| **A write is reported as failed although the file changed**       | The post-write check reads the file back with your **Reading priority**: another source (e.g. EXIF before XMP) may win and differ from what was written. Check **Settings > Metadata** and the failure details.                                                                            |
| **A scan is refused: "already in progress or waiting"**           | A task of the same kind already covers this folder (or the whole library). Wait for it, or stop it first.                                                                                                                                                                                  |
| **GPS cannot be erased on some photos**                           | The GPS sits in EXIF and the file is written through a sidecar (such as RAW / PNG / WebP, or JPEG / HEIC when **Write to XMP sidecars only** is enabled), so the original EXIF GPS is left untouched (see [section 8](#8-maps-geolocation-and-private-zones)).                                        |
| **Rotation is refused on a shared `photo.xmp` pair**              | Two files sharing `photo.xmp` in the same folder (e.g. RAW + JPEG) have different native EXIF orientations, so one `tiff:Orientation` tag cannot orient both. Switch to `photo.ext.xmp` in **Settings > Metadata > XMP Sidecar**, change one of the filenames or store the two files in separate folders.                          |
| **Camera / lens / focal length editing reports a shared sidecar conflict** | Files sharing `photo.xmp` would receive different values, but they share one metadata record. Apply the same value to them, or switch to `photo.ext.xmp` in **Settings > Metadata > XMP Sidecar**, change one of the filenames or store the two files in separate folders. |
| **A duplicate search warns that many photos have no hashes**      | The first search must hash photos once. Let it run (it can be interrupted and resumed), or precompute from **Settings > Search > Duplicates**; the hashes are then reused.                                                                                                                 |
| **Hashes are marked expired**                                     | The file changed since the hash was computed (new pixels, or an edit made outside Photoboggan). Run the duplicate search again or recompute hashes in **Settings > Search > Duplicates**; metadata-only edits made in Photoboggan do not expire them.                                      |
| **The Import button does not appear**                             | Enable **Automatically detect connected photo media** in **Settings > Storage > Import**, check the marker paths (`DCIM`, `PRIVATE/M4ROOT`…), and make sure the card is not excluded by the device list. The button also appears when the import view is open.                             |
| **Import says files were already imported**                       | Photoboggan remembers each card's files. Use **Since last import** to filter to shots taken since the previous import, or **Manage devices & history…** to purge or clear the history.                                                                                                     |
| **Import destination is refused**                                 | The destination must be inside a folder already tracked by the library. Add the folder in **Settings > General > Library** first.                                                                                                                                                          |
| **Update check is disabled**                                      | It is unavailable in **Offline mode**. With automatic checks off, **Check now** still works.                                                                                                                                                                                               |
| **A private zone's map stays blank**                              | The zone download is *incomplete* or *failed*, and a private zone never fetches tiles online. Re-run the download from the zones window.                                                                                                                                                   |
| **Cannot delete the content-search model (Windows)**              | A loaded model file is locked by Windows: stop the analysis and disable content search first.                                                                                                                                                                                              |
| **The app started with default settings / lost my data folder**   | The `config.json` file (OS app-config folder) was unreadable and set aside as `config.json.invalid-…`. Restore it, or set the data location again in **Settings > Storage**.                                                                                                               |
| **Copy / Move cannot be cancelled**                               | Copies and file moves between disks cannot be interrupted mid-file or during SHA-256 check. Be patient. Note standard OS file copy is used.                                                                                                                                                |
| **I cannot fold some keyword sections in the keywords panel**     | Sections of the keyword tree cannot be folded if they contain active descendants.                                                                                                                                                                                                          |
| **Keywords from another program look different**                  | The *Reading priority* decides which format wins. Adjust it and rescan the collection.                                                                                                                                                                                                     |
| **No People section / face options**                              | Enable **Read face data** and/or **face detection** in **Settings > Faces**.                                                                                                                                                                                                               |
| **Face model won't download**                                     | Check that **Offline mode** is off, or install the model manually from a folder.                                                                                                                                                                                                           |
| **RAW photo looks low-res**                                       | Photoboggan displays the embedded camera preview, by design.                                                                                                                                                                                                                               |
| **Faces in faces review look low-res**                            | By default, faces are cropped from the cached photo thumbnail. Enable **Settings > Faces > Re-render blurry faces below** (`64`, `96`, or `120 px`) to re-crop small faces in memory from the original JPEG, RAW embedded preview, or HEIC (RAM-only, no extra disk usage), or raise **Settings > Storage > Thumbnail cache > Max resolution**. |
| **Faces are not written as they're confirmed**                    | In Faces review, writes are batched to limit disk writes (a photo often has several faces): click **Write to files** (`Ctrl`+`Enter`), or confirm writing when closing the app. Edits made directly on **Preview or Fullscreen** face overlays are written automatically when you leave the photo. |
| **External drive or network share disconnected**                  | Photos on it are kept in the catalog, not treated as deleted. Reconnect it and they are back.                                                                                                                                                                                              |

To report a problem or suggest an idea, use the link in **Settings > About** (GitHub).
