//! Synchronisation incrémentale du catalogue avec le disque : fichiers ajoutés, modifiés ou supprimés hors de l'application.
//!
//! Le parcours des dossiers ne lit que la taille et la date de modification (fournies par l'énumération des dossiers,
//! sans ouvrir les fichiers). L'EXIF n'est relu que pour les fichiers nouveaux ou modifiés, avec 2 threads au plus
//! pour ne pas gêner l'interface.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use rayon::prelude::*;
use rusqlite::params;
use serde::Serialize;
use walkdir::WalkDir;

use crate::db::{self, DbPool, Photo};
use crate::{is_inside_folder, tracked_root_is_reachable};

static RUNNING: AtomicBool = AtomicBool::new(false);

/// Une synchronisation est en cours (le changement d'emplacement des données est alors refusé).
pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

struct RunningGuard;

impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Maximum number of crash-leftover temporary items returned in one sync result.
const MAX_TEMP_LEFTOVERS: usize = 50;

/// Confirms a file is genuinely missing (`NotFound`), using double-checked locking with `exiftool::path_lock`
/// so a transient absence during an in-flight ExifTool rename is never mistaken for a deletion.
/// Zero lock overhead when the file exists.
pub(crate) fn is_definitely_missing(path: &str) -> bool {
    if !matches!(fs::metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        return false;
    }
    let _guard = crate::exiftool::path_lock(Path::new(path));
    matches!(fs::metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// Returns true for temporary files or folders left behind by an interrupted write, rename, resize, or copy.
pub(crate) fn is_crash_temp_entry(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else { return false; };
    name.ends_with("_exiftool_tmp")
        || name.starts_with(".photoboggan-rename-")
        || name.starts_with(".photoboggan-backup-")
        || name.starts_with(".photoboggan-resize-")
        || name.starts_with(".photoboggan-tmp-")
        || (name.contains(".photoboggan-") && name.ends_with(".tmp.xmp"))
}

/// Chemins concernés par la synchronisation ; l'interface recharge ensuite la liste des photos.
#[derive(Serialize, Default)]
pub struct SyncChanges {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
    pub temp_leftovers: Vec<String>,
    pub temp_leftovers_total: usize,
    pub temp_leftovers_log: Option<String>,
}

fn system_time_millis(time: std::io::Result<std::time::SystemTime>) -> i64 {
    time.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64)
}

/// Modification date in milliseconds since 1970 (0 when unavailable).
pub fn modified_millis(metadata: &fs::Metadata) -> i64 { system_time_millis(metadata.modified()) }

/// Current time in milliseconds since 1970 (same clock as the interface's `Date.now()`).
pub fn now_millis() -> i64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |duration| duration.as_millis() as i64)
}

/// Effective modification date (ms) of an image: the later of `image_modified` (its own mtime, 0 if unknown) and the mtime of the sidecar it
/// reads (`exif::active_sidecar`, the only place that picks it), 0 without sidecar. This is `photos.effective_modified`; `photos.modified` itself
/// stays the image's mtime, because the incremental sync compares it with the image files only.
pub fn effective_modified_millis(image: &Path, image_modified: i64) -> i64 {
    let sidecar_modified = crate::exif::active_sidecar(image)
        .and_then(|sidecar| fs::metadata(sidecar).ok())
        .map_or(0, |metadata| modified_millis(&metadata));
    image_modified.max(sidecar_modified)
}

/// Target file and its expected `effective_modified` timestamp (ms) for external-modification checks before Undo.
#[derive(serde::Deserialize)]
pub struct ExternalModificationTarget {
    pub path: String,
    pub expected_effective_modified: i64,
}

/// Returns the paths from `targets` whose current `effective_modified_millis` differs from `expected_effective_modified`.
pub fn find_externally_modified(targets: &[ExternalModificationTarget]) -> Vec<String> {
    let mut modified = Vec::new();
    for target in targets {
        if target.expected_effective_modified <= 0 { continue; }
        let path = Path::new(&target.path);
        let Ok(meta) = fs::metadata(path) else { continue; };
        let current = effective_modified_millis(path, modified_millis(&meta));
        if current > 0 && current != target.expected_effective_modified {
            modified.push(target.path.clone());
        }
    }
    modified
}

/// Stores the modification date (ms) of files, by path (one transaction: all or nothing), without marking them as read.
pub fn store_modified(conn: &rusqlite::Connection, items: &[(String, i64)]) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    {
        let mut update = tx.prepare_cached("UPDATE photos SET modified = ?1, created = CASE WHEN ?3 > 0 THEN ?3 ELSE created END, effective_modified = ?4 WHERE path = ?2")?;
        for (path, modified) in items {
            let created = fs::metadata(path).ok().map_or(0, |m| system_time_millis(m.created()));
            update.execute(params![modified, path, created, effective_modified_millis(Path::new(path), *modified)])?;
        }
    }
    tx.commit()
}

/// Photo metadata read from disk on a worker thread, ready to persist in one SQLite transaction.
pub(crate) struct ReadPhoto {
    pub photo: Photo,
    pub modified: i64,
    pub created: i64,
    pub effective_modified: i64,
    pub keyword_paths: Vec<Vec<String>>,
    pub faces: crate::faces::PhotoFaces,
    /// `exiftool::write_epoch()` captured before reading disk so `store_read_batch` skips overwriting newer writes.
    pub read_epoch: u64,
}

/// Files under `root` read since `since` (ms), with the size and modification date they had then: path -> (size, modified).
pub fn read_since(conn: &rusqlite::Connection, root: &str, since: i64) -> rusqlite::Result<HashMap<String, (i64, i64)>> {
    let mut statement = conn.prepare("SELECT path, file_size, modified FROM photos WHERE path IS NOT NULL AND scanned_at >= ?1")?;
    let rows = statement.query_map(params![since], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?.unwrap_or(0), row.get::<_, Option<i64>>(2)?.unwrap_or(0))))?;
    let mut read = HashMap::new();
    for row in rows {
        let (path, size, modified) = row?;
        if is_inside_folder(root, &path) { read.insert(path, (size, modified)); }
    }
    Ok(read)
}

/// The file was read by the scan being resumed and has not changed since (same size and modification date): it can be skipped.
pub fn already_read(read: &HashMap<String, (i64, i64)>, path: &str, size: i64, modified: i64) -> bool {
    matches!(read.get(path), Some(&(read_size, read_modified)) if read_size == size && read_modified == modified && modified != 0)
}

/// Persists a batch of read photos (rows, orientation, dates, hierarchical keywords, faces) in one SQLite transaction.
/// Skips any item written by a newer metadata write (`exiftool::was_written_since`).
/// On failure, rolls back and marks existing non-stale rows in the batch `file_size = -1` so the next sync re-reads them.
pub(crate) fn store_read_batch(conn: &rusqlite::Connection, items: &[ReadPhoto]) -> Result<(), String> {
    store_read_batch_with_cache(conn, items, None)
}

pub(crate) fn store_read_batch_with_cache(
    conn: &rusqlite::Connection,
    items: &[ReadPhoto],
    cache_dirs: Option<&crate::ImageCacheDirs>,
) -> Result<(), String> {
    if items.is_empty() { return Ok(()); }
    let mut persisted = 0usize;
    let mut orientation_changed: Vec<String> = Vec::new();
    let stored = (|| -> Result<(), String> {
        let scanned_at = now_millis();
        let tx = conn.unchecked_transaction().map_err(|e| format!("transaction not started: {e}"))?;
        {
            let check_geometry = crate::faces::has_face_scans(&tx).map_err(|e| format!("faces not stored: {e}"))?;
            let (mut node_cache, mut touched) = (HashMap::new(), HashSet::new());
            let mut prev_ori_stmt = cache_dirs
                .map(|_| tx.prepare_cached("SELECT COALESCE(orientation, 1) FROM photos WHERE path = ?1"))
                .transpose()
                .map_err(|e| format!("orientation check failed: {e}"))?;
            let mut upsert = tx.prepare_cached(
                "INSERT INTO photos (path, filename, date_taken, aperture, shutter_speed, iso, focal_length, manufacturer, camera_model, width, height, file_size, rating, color_flag, keywords, caption, lens_model, title, pick_flag, gps_lat, gps_lon, flash, author, copyright, credit, usage_terms, author_email, orientation, view_fix, modified, effective_modified, created, scanned_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33)
                 ON CONFLICT(path) DO UPDATE SET filename=excluded.filename, date_taken=excluded.date_taken, aperture=excluded.aperture, shutter_speed=excluded.shutter_speed, iso=excluded.iso, focal_length=excluded.focal_length, manufacturer=excluded.manufacturer, camera_model=excluded.camera_model, width=excluded.width, height=excluded.height, file_size=excluded.file_size, rating=excluded.rating, color_flag=excluded.color_flag, keywords=excluded.keywords, caption=excluded.caption, lens_model=excluded.lens_model, title=excluded.title, pick_flag=excluded.pick_flag, gps_lat=excluded.gps_lat, gps_lon=excluded.gps_lon, flash=excluded.flash, author=excluded.author, copyright=excluded.copyright, credit=excluded.credit, usage_terms=excluded.usage_terms, author_email=excluded.author_email, orientation=excluded.orientation, view_fix=excluded.view_fix, modified=excluded.modified, effective_modified=excluded.effective_modified, created=CASE WHEN excluded.created > 0 THEN excluded.created ELSE photos.created END, scanned_at=excluded.scanned_at
                 RETURNING id",
            ).map_err(|e| format!("photos not stored: {e}"))?;
            for item in items {
                let p = &item.photo;
                // A metadata write touched this file after `read_photo` started: the catalog already has fresher data.
                if crate::exiftool::was_written_since(Path::new(&p.path), item.read_epoch) {
                    continue;
                }
                if let Some(stmt) = prev_ori_stmt.as_mut() {
                    if let Ok(prev_ori) = stmt.query_row(params![p.path], |row| row.get::<_, u32>(0)) {
                        if prev_ori != item.faces.orientation {
                            orientation_changed.push(p.path.clone());
                        }
                    }
                }
                let photo_id: i64 = upsert.query_row(params![
                    p.path, p.filename, p.date_taken, p.aperture, p.shutter_speed, p.iso, p.focal_length, p.manufacturer, p.camera_model,
                    p.width, p.height, p.file_size, p.rating, p.color_flag, p.keywords, p.caption, p.lens_model, p.title, p.pick_flag,
                    p.gps_lat, p.gps_lon, p.flash, p.author, p.copyright, p.credit, p.usage_terms, p.author_email,
                    item.faces.orientation, item.faces.view_fix, item.modified, item.effective_modified, item.created, scanned_at
                ], |row| row.get(0)).map_err(|e| format!("photos not stored: {e}"))?;
                crate::keywords::store_photo_keywords_by_id(&tx, photo_id, &item.keyword_paths, &mut node_cache).map_err(|e| format!("keywords not stored: {e}"))?;
                if check_geometry || item.faces.regions.is_some() {
                    crate::faces::store_photo_faces_by_id(&tx, photo_id, i64::from(p.width), i64::from(p.height), &item.faces, check_geometry, &mut touched)
                        .map_err(|e| format!("faces not stored: {e}"))?;
                }
                persisted += 1;
            }
            if !touched.is_empty() { crate::faces::finish_touched_persons(&tx, touched).map_err(|e| format!("faces not stored: {e}"))?; }
        }
        tx.commit().map_err(|e| format!("transaction not committed: {e}"))
    })();
    if stored.is_ok() {
        // Strictly after `tx.commit()` (see invariants.md §3): concurrent suggestion builds must see committed links.
        if let Some(dirs) = cache_dirs {
            for path in &orientation_changed {
                for file in [
                    crate::thumbnail_cache_file(&dirs.thumbnails, path).ok(),
                    crate::raw_preview_cache_file(&dirs.raw_previews, path).ok(),
                ]
                .into_iter()
                .flatten()
                {
                    let _ = fs::remove_file(file);
                }
            }
        }
        if persisted > 0 {
            crate::semantic_keywords::on_keywords_changed();
        }
    } else if let Err(error) = &stored {
        let marked = conn.unchecked_transaction().and_then(|tx| {
            {
                let mut mark = tx.prepare_cached("UPDATE photos SET file_size = -1 WHERE path = ?1")?;
                for item in items {
                    if !crate::exiftool::was_written_since(Path::new(&item.photo.path), item.read_epoch) {
                        mark.execute(params![item.photo.path])?;
                    }
                }
            }
            tx.commit()
        });
        if let Err(mark_error) = marked { eprintln!("Photos not marked for re-reading ({error}): {mark_error}"); }
    }
    stored
}

/// Retire des photos du catalogue, par chemin (une transaction : tout ou rien).
fn delete_photos(conn: &rusqlite::Connection, paths: &[String]) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for path in paths { tx.execute("DELETE FROM photos WHERE path = ?", params![path])?; }
    tx.commit()
}

// Supported formats (first scan and sync), besides RAW (`thumbnails::RAW_EXTENSIONS`) and videos (`video::VIDEO_EXTENSIONS`).
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    // Standard formats
    "jpg", "jpeg", "png", "webp", "avif", "gif", "bmp", "jfif",
    // HEIC / HEIF (decoding and metadata: heif.rs)
    "heic", "heif", "hif",
    // Tried then removed:
    // jp2 (does not work), svg (thumbnail only)
];
pub fn is_photo_file(path: &Path) -> bool {
    // Les vidéos (video.rs) sont cataloguées comme les photos : même scan, même synchronisation incrémentale.
    crate::video::is_video_path(path) || path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            let ext_lower = ext.to_ascii_lowercase();
            SUPPORTED_EXTENSIONS.contains(&ext_lower.as_str()) || crate::thumbnails::is_raw_extension(&ext_lower)
        })
}

/// Snapshot of an image's active XMP sidecar `(path, len, modified_millis)`, if any.
pub(crate) fn active_sidecar_snapshot(image: &Path) -> Option<(std::path::PathBuf, u64, i64)> {
    let sidecar = crate::exif::active_sidecar(image)?;
    let meta = fs::metadata(&sidecar).ok()?;
    Some((sidecar, meta.len(), modified_millis(&meta)))
}

/// Reads a photo's metadata from disk, along with its timestamps, hierarchical keywords, and face regions.
/// Returns an error if the file or its active sidecar is unreadable or changed during the read: it will be re-read on the next sync.
pub(crate) fn read_photo(path: &str, file_size: i64, modified: i64) -> Result<ReadPhoto, String> {
    read_photo_with(path, file_size, modified, crate::exif::read_exif)
}

fn read_photo_with(
    path: &str,
    file_size: i64,
    modified: i64,
    read_exif_fn: impl FnOnce(&Path) -> crate::exif::ExifMetadata,
) -> Result<ReadPhoto, String> {
    let source = Path::new(path);
    let read_epoch = crate::exiftool::write_epoch();
    let sidecar_before = active_sidecar_snapshot(source);
    fs::File::open(source).map_err(|error| format!("file not readable: {error}"))?;
    let exif_data = read_exif_fn(source);
    let after = fs::metadata(source).map_err(|error| format!("file not readable after the read: {error}"))?;
    if after.len() as i64 != file_size || modified_millis(&after) != modified {
        return Err("file changed during the read".to_string());
    }
    let sidecar_after = active_sidecar_snapshot(source);
    if sidecar_after != sidecar_before {
        return Err("sidecar changed during the read".to_string());
    }
    let created = system_time_millis(after.created());
    let effective_modified = sidecar_after.map_or(modified, |(_, _, sidecar_modified)| modified.max(sidecar_modified));
    let photo = Photo {
        id: 0,
        path: path.to_string(),
        filename: source.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default(),
        date_taken: exif_data.date_taken,
        aperture: exif_data.aperture,
        shutter_speed: exif_data.shutter_speed,
        iso: exif_data.iso,
        focal_length: exif_data.focal_length,
        manufacturer: exif_data.manufacturer,
        camera_model: exif_data.camera_model,
        lens_model: exif_data.lens_model,
        width: exif_data.width,
        height: exif_data.height,
        file_size,
        rating: exif_data.rating,
        color_flag: exif_data.color_flag,
        pick_flag: exif_data.pick_flag,
        keywords: exif_data.keywords,
        title: exif_data.title,
        caption: exif_data.caption,
        gps_lat: exif_data.gps.map(|(latitude, _)| latitude),
        gps_lon: exif_data.gps.map(|(_, longitude)| longitude),
        flash: exif_data.flash,
        modified,
        effective_modified,
        created,
        orientation: exif_data.faces.orientation,
        view_fix: exif_data.faces.view_fix,
        author: exif_data.rights.author,
        copyright: exif_data.rights.copyright,
        credit: exif_data.rights.credit,
        usage_terms: exif_data.rights.usage_terms,
        author_email: exif_data.rights.author_email,
    };
    Ok(ReadPhoto { photo, modified, created, effective_modified, keyword_paths: exif_data.keyword_paths, faces: exif_data.faces, read_epoch })
}

struct KnownPhoto {
    file_size: i64,
    modified: i64,
    effective_modified: i64,
    seen: bool,
}

pub(crate) fn xmp_lookup_key(path: &Path) -> String {
    #[cfg(windows)]
    { path.to_string_lossy().replace('\\', "/").to_lowercase() }
    #[cfg(not(windows))]
    {
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xmp")) {
            path.with_extension("xmp").to_string_lossy().into_owned()
        } else {
            path.to_string_lossy().into_owned()
        }
    }
}

/// Finds catalogued photos in the same folder (excluding `exclude_ids`) that share the same active `photo.xmp`
/// sidecar as `source_path`. Returns immediately when `source_path` does not use a `Compatible` (`photo.xmp`) sidecar.
pub(crate) fn find_shared_sidecar_siblings(
    conn: &rusqlite::Connection,
    source_path: &Path,
    exclude_ids: &HashSet<i64>,
) -> Vec<(i64, String)> {
    let Some(crate::exif::ActiveSidecar::Compatible(compat_path)) = crate::exif::active_sidecar_kind(source_path) else {
        return Vec::new();
    };
    let Some(parent) = source_path.parent() else { return Vec::new(); };
    let Some(stem) = source_path.file_stem().map(|s| s.to_string_lossy().to_lowercase()) else {
        return Vec::new();
    };
    let compat_key = xmp_lookup_key(&compat_path);
    let (start, end) = db::folder_bounds(&parent.to_string_lossy());
    let folder_sql = db::folder_range_sql("path", false, 1, 2);
    let sql = format!("SELECT id, path FROM photos WHERE {folder_sql}");
    let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new(); };
    let Ok(rows) = stmt.query_map(params![start, end], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))) else {
        return Vec::new();
    };
    rows.flatten()
        .filter(|(id, path)| {
            if exclude_ids.contains(id) {
                return false;
            }
            let p = Path::new(path);
            p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == stem)
                && matches!(crate::exif::active_sidecar_kind(p), Some(crate::exif::ActiveSidecar::Compatible(c)) if xmp_lookup_key(&c) == compat_key)
        })
        .collect()
}

/// Returns true when an active sidecar mtime indicates an external sidecar edit not yet reflected in `effective_modified`.
fn sidecar_needs_reread(recorded_modified: i64, recorded_effective_modified: i64, sidecar_mtime: i64) -> bool {
    if recorded_modified <= 0 || sidecar_mtime <= recorded_modified {
        return false;
    }
    recorded_effective_modified == 0 || sidecar_mtime != recorded_effective_modified
}

#[cfg(any(windows, test))]
enum CaseRenameMatch {
    AlreadySeen,
    Renamed { old_path: String, file_size: i64, modified: i64 },
    NotFound,
}

/// Resolves a walked `new_path` against `known` on case-insensitive filesystems (Windows):
/// if a recorded entry differs only by case (`IMG.jpg` -> `img.jpg`), migrates its key in `known`
/// so the photo keeps its catalog `id` and is never treated as removed or duplicated.
#[cfg(any(windows, test))]
fn resolve_case_rename(
    known: &mut HashMap<String, KnownPhoto>,
    known_lower: &mut HashMap<String, String>,
    new_path: &str,
) -> CaseRenameMatch {
    let key = new_path.to_lowercase();
    let Some(old_path) = known_lower.get(&key).cloned() else {
        return CaseRenameMatch::NotFound;
    };
    let Some(mut entry) = known.remove(&old_path) else {
        return CaseRenameMatch::NotFound;
    };
    if entry.seen {
        known.insert(old_path, entry);
        return CaseRenameMatch::AlreadySeen;
    }
    let (file_size, modified) = (entry.file_size, entry.modified);
    entry.seen = true;
    known.insert(new_path.to_string(), entry);
    known_lower.insert(key, new_path.to_string());
    CaseRenameMatch::Renamed { old_path, file_size, modified }
}

/// Applies case-only path renames in one transaction so photos keep their `id` (albums, faces, embeddings, hashes).
#[cfg(any(windows, test))]
fn apply_case_renames(conn: &rusqlite::Connection, renames: &[(String, String)]) -> rusqlite::Result<()> {
    if renames.is_empty() { return Ok(()); }
    let tx = conn.unchecked_transaction()?;
    {
        let mut update = tx.prepare_cached("UPDATE photos SET path = ?1, filename = ?2 WHERE path = ?3")?;
        for (old_path, new_path) in renames {
            let filename = Path::new(new_path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            update.execute(params![new_path, filename, old_path])?;
        }
    }
    tx.commit()
}

/// The path is one of the `excluded` folders or lies inside one.
fn is_excluded(excluded: &[String], path: &str) -> bool {
    let normalize = |value: &str| value.replace('\\', "/").trim_end_matches('/').to_lowercase();
    excluded.iter().any(|folder| normalize(folder) == normalize(path) || is_inside_folder(folder, path))
}

/// Compare les dossiers suivis au catalogue :
/// - nouveau fichier : ajouté ;
/// - taille ou date de modification différentes : métadonnées relues ;
/// - fichier introuvable (dossier suivi joignable) : retiré ;
/// - ligne sans date enregistrée (catalogue antérieur à cette colonne ou scan manuel) : on enregistre simplement la date
///   si la taille n'a pas changé, sans relire le fichier.
///
/// Un seul passage à la fois : un appel pendant une synchronisation en cours ne fait rien.
///
/// `excluded`: folders of paused scans, left alone (neither read nor checked for removals): the scan reads them when it is resumed,
/// instead of the synchronization reading a whole paused root folder in the background.
#[cfg(test)]
pub fn sync_library(pool: &DbPool, excluded: &[String]) -> Result<SyncChanges, String> {
    sync_library_with_cache(pool, excluded, None)
}

pub(crate) fn sync_library_with_cache(
    pool: &DbPool,
    excluded: &[String],
    cache_dirs: Option<&crate::ImageCacheDirs>,
) -> Result<SyncChanges, String> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(SyncChanges::default());
    }
    let _guard = RunningGuard;
    let conn = pool.get().map_err(|error| error.to_string())?;
    // Un disque débranché ou un partage coupé n'est jamais pris pour une suppression : seuls les dossiers joignables sont parcourus.
    let roots: Vec<String> = db::get_folders(pool)
        .into_iter()
        .map(|folder| folder.path)
        .filter(|root| tracked_root_is_reachable(root))
        .collect();
    if roots.is_empty() {
        return Ok(SyncChanges::default());
    }

    let mut known: HashMap<String, KnownPhoto> = HashMap::new();
    #[cfg(windows)]
    let mut known_lower: HashMap<String, String> = HashMap::new();
    {
        let mut statement = conn
            .prepare("SELECT path, file_size, modified, effective_modified FROM photos WHERE path IS NOT NULL")
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                ))
            })
            .map_err(|error| error.to_string())?;
        for row in rows {
            let (path, file_size, modified, effective_modified) = row.map_err(|error| error.to_string())?;
            #[cfg(windows)]
            known_lower.insert(path.to_lowercase(), path.clone());
            known.insert(path, KnownPhoto { file_size, modified, effective_modified, seen: false });
        }
    }

    let mut operations_in_flight = crate::exiftool::has_active_writes() || crate::running_tasks() > 0;
    let mut temp_seen: HashSet<String> = HashSet::new();
    let mut temp_leftovers: Vec<String> = Vec::new();
    let mut temp_leftovers_total: usize = 0;
    // (path, file_size, modified, is_new)
    let mut changed: Vec<(String, i64, i64, bool)> = Vec::new();
    let mut baseline: Vec<(String, i64)> = Vec::new();
    let mut xmp_mtimes: HashMap<String, i64> = HashMap::new();
    #[cfg(windows)]
    let mut case_renames: Vec<(String, String)> = Vec::new();
    for root in &roots {
        let mut walk = WalkDir::new(root).into_iter().filter_entry(|entry| !is_excluded(excluded, &entry.path().to_string_lossy()));
        while let Some(item) = walk.next() {
            let Ok(entry) = item else { continue; };
            if entry.path_is_symlink() {
                continue;
            }
            if is_crash_temp_entry(entry.path()) {
                let path_str = entry.path().to_string_lossy().to_string();
                if temp_seen.insert(path_str.clone()) {
                    temp_leftovers_total += 1;
                    if temp_leftovers.len() < MAX_TEMP_LEFTOVERS {
                        temp_leftovers.push(path_str);
                    }
                }
                if entry.file_type().is_dir() {
                    walk.skip_current_dir();
                }
                continue;
            }
            if entry.file_type().is_dir() {
                continue;
            }
            if entry.path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xmp")) {
                if let Ok(metadata) = entry.metadata() {
                    xmp_mtimes.insert(xmp_lookup_key(entry.path()), modified_millis(&metadata));
                }
                continue;
            }
            if !is_photo_file(entry.path()) {
                continue;
            }
            let Some(path) = entry.path().to_str() else {
                eprintln!("Skipping non-UTF8 path during library sync: {}", entry.path().display());
                continue;
            };
            let path = path.to_string();
            let existing = match known.get_mut(&path) {
                Some(entry) if entry.seen => continue, // nested tracked folders: process each file once
                Some(entry) => {
                    entry.seen = true;
                    Some((entry.file_size, entry.modified))
                }
                None => {
                    #[cfg(windows)]
                    {
                        match resolve_case_rename(&mut known, &mut known_lower, &path) {
                            CaseRenameMatch::AlreadySeen => continue,
                            CaseRenameMatch::Renamed { old_path, file_size, modified } => {
                                case_renames.push((old_path, path.clone()));
                                Some((file_size, modified))
                            }
                            CaseRenameMatch::NotFound => None,
                        }
                    }
                    #[cfg(not(windows))]
                    { None }
                }
            };
            let Ok(metadata) = entry.metadata() else { continue; };
            let (size, modified) = (metadata.len() as i64, modified_millis(&metadata));
            match existing {
                None => {
                    #[cfg(windows)]
                    known_lower.insert(path.to_lowercase(), path.clone());
                    known.insert(path.clone(), KnownPhoto { file_size: size, modified, effective_modified: 0, seen: true });
                    changed.push((path, size, modified, true));
                }
                Some((s, m)) if s != size || (m != 0 && m != modified) => changed.push((path, size, modified, false)),
                Some((_, 0)) => baseline.push((path, modified)),
                Some(_) => {}
            }
        }
    }

    // Check active sidecars in RAM (zero extra stat/read_dir) when any .xmp was walked or a catalogued photo had an active sidecar.
    let had_sidecars = known.values().any(|entry| entry.seen && entry.modified > 0 && entry.effective_modified > entry.modified);
    if !xmp_mtimes.is_empty() || had_sidecars {
        let already_changed: HashSet<&str> = changed.iter().map(|(p, _, _, _)| p.as_str()).collect();
        let compatible_naming = crate::exiftool::compatible_sidecar_naming();
        let mut sidecar_changed: Vec<(String, i64, i64, bool)> = Vec::new();
        for (path, entry) in &known {
            if !entry.seen || already_changed.contains(path.as_str()) {
                continue;
            }
            let [appended, compatible] = crate::exif::sidecar_candidates(Path::new(path));
            let (first, second) = if compatible_naming { (&compatible, &appended) } else { (&appended, &compatible) };
            let sidecar_mtime = xmp_mtimes
                .get(&xmp_lookup_key(first))
                .or_else(|| xmp_mtimes.get(&xmp_lookup_key(second)))
                .copied();
            match sidecar_mtime {
                Some(mtime) if sidecar_needs_reread(entry.modified, entry.effective_modified, mtime) => {
                    sidecar_changed.push((path.clone(), entry.file_size, entry.modified, false));
                }
                None if entry.modified > 0 && entry.effective_modified > entry.modified => {
                    sidecar_changed.push((path.clone(), entry.file_size, entry.modified, false));
                }
                _ => {}
            }
        }
        changed.extend(sidecar_changed);
    }

    // Guard against unmounted mount points (e.g. an empty `/mnt/nas` directory):
    // never remove cataloged photos under a root that appears completely empty or unreadable.
    let non_empty_roots: Vec<&String> = roots
        .iter()
        .filter(|root| fs::read_dir(root).ok().and_then(|mut it| it.next()).is_some())
        .collect();

    // Absence from the walk is not enough (transient read error or in-flight write): confirm the file is actually missing.
    let removed: Vec<String> = known
        .into_iter()
        .filter(|(path, entry)| !entry.seen && non_empty_roots.iter().any(|root| is_inside_folder(root, path)) && !is_excluded(excluded, path))
        .filter(|(path, _)| is_definitely_missing(path))
        .map(|(path, _)| path)
        .collect();

    operations_in_flight |= crate::exiftool::has_active_writes() || crate::running_tasks() > 0;
    if operations_in_flight {
        temp_leftovers.clear();
        temp_leftovers_total = 0;
    }

    if !temp_leftovers.is_empty() {
        eprintln!("Crash-leftover temporary items found ({temp_leftovers_total}): {}", temp_leftovers.join(", "));
    }

    #[cfg(windows)]
    let has_case_renames = !case_renames.is_empty();
    #[cfg(not(windows))]
    let has_case_renames = false;

    if changed.is_empty() && baseline.is_empty() && removed.is_empty() && !has_case_renames {
        return Ok(SyncChanges {
            temp_leftovers,
            temp_leftovers_total,
            ..Default::default()
        });
    }

    // Apply external case-only renames before upserts/baseline updates so rows keep their id.
    #[cfg(windows)]
    apply_case_renames(&conn, &case_renames).map_err(|error| error.to_string())?;

    if !changed.is_empty() {
        let threads = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .map_err(|error| error.to_string())?;
        let read: Vec<Result<ReadPhoto, String>> = threads.install(|| {
            changed.par_iter().map(|(path, size, modified, _)| read_photo(path, *size, *modified)).collect()
        });
        let mut batch: Vec<ReadPhoto> = Vec::with_capacity(read.len());
        // Unreadable files or files modified during the read: neither stored nor reported, re-read on next sync.
        let mut unread: HashSet<String> = HashSet::new();
        for ((path, _, _, _), outcome) in changed.iter().zip(read) {
            match outcome {
                Ok(item) => batch.push(item),
                Err(error) => {
                    eprintln!("File skipped by the synchronization ({path}): {error}");
                    unread.insert(path.clone());
                }
            }
        }
        changed.retain(|(path, _, _, _)| !unread.contains(path));
        for chunk in batch.chunks(500) {
            store_read_batch_with_cache(&conn, chunk, cache_dirs)
                .map_err(|error| format!("Synchronization stopped: {error}"))?;
        }
    }

    // Lignes sans date enregistrée (taille inchangée) et fichiers disparus.
    store_modified(&conn, &baseline).map_err(|error| error.to_string())?;
    delete_photos(&conn, &removed).map_err(|error| error.to_string())?;

    let (added, updated): (Vec<(String, i64, i64, bool)>, Vec<(String, i64, i64, bool)>) =
        changed.into_iter().partition(|item| item.3);
    let added_paths: Vec<String> = added.into_iter().map(|item| item.0).collect();
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut updated_paths: Vec<String> = updated.into_iter().map(|item| item.0).collect();
    #[cfg(windows)]
    if !case_renames.is_empty() {
        let existing_reported: HashSet<String> = added_paths.iter().chain(updated_paths.iter()).cloned().collect();
        for (_, new_path) in case_renames {
            if !existing_reported.contains(&new_path) {
                updated_paths.push(new_path);
            }
        }
    }
    Ok(SyncChanges {
        added: added_paths,
        updated: updated_paths,
        removed,
        temp_leftovers,
        temp_leftovers_total,
        temp_leftovers_log: None,
    })
}

#[cfg(test)]
#[path = "tests/library_sync.rs"]
mod tests;
