//! Lens model inspection, autocomplete listing, and batch editing via `ExifTool`.
//!
//! Reuses `exif::write_metadata_locked` (same atomic/recovery pipeline as keywords, rights, geolocation, and dates),
//! `keep_cached_images` + `restamp_photo_caches` (zero thumbnail/hash regeneration), and `library_sync::find_shared_sidecar_siblings`.

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tauri::{Emitter, State};

use crate::db::DbPool;
use crate::exif::{self, ExifMetadata, MetadataUpdate, SidecarConflict};
use crate::AppState;

/// Distinct lens model in the catalogue with its total photo count (unfiltered by privacy sets).
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct LensCount {
    pub name: String,
    pub count: i64,
}

pub(crate) fn list_lenses_in(conn: &Connection) -> Result<Vec<LensCount>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT TRIM(lens_model) AS name, COUNT(*) AS cnt
             FROM photos
             WHERE TRIM(COALESCE(lens_model, '')) != ''
             GROUP BY TRIM(lens_model)
             ORDER BY cnt DESC, name COLLATE NOCASE ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(LensCount {
                name: row.get(0)?,
                count: row.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| e.to_string())
}

/// Lists all distinct non-empty lens models across the whole catalogue with their counts.
#[tauri::command(async)]
pub fn get_lenses(state: State<'_, AppState>) -> Result<Vec<LensCount>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|e| e.to_string())?;
    list_lenses_in(&conn)
}

/// Disk-inspected lens state of a single photo, returned to the Lens Edit modal.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PhotoLensInfo {
    pub photo_id: i64,
    pub path: String,
    pub filename: String,
    pub lens_model: String,
    pub exif_lens: Option<String>,
    pub has_xmp_lens: bool,
    /// `"file"` (JPEG/HEIC in normal mode) or `"sidecar"`.
    pub write_target: &'static str,
    /// Normalized target sidecar path key when `write_target == "sidecar"`, for shared-sidecar conflict checks.
    pub sidecar_key: Option<String>,
}

pub(crate) fn inspect_lenses_in(conn: &Connection, photo_ids: &[i64]) -> Result<Vec<PhotoLensInfo>, String> {
    if photo_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json = serde_json::to_string(photo_ids).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, path, filename FROM photos WHERE id IN (SELECT value FROM json_each(?1))")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([ids_json], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut by_id: HashMap<i64, (String, String)> = HashMap::new();
    for row in rows {
        let (id, path, filename) = row.map_err(|e| e.to_string())?;
        by_id.insert(id, (path, filename));
    }
    let ordered: Vec<(i64, String, String)> = photo_ids
        .iter()
        .filter_map(|id| by_id.remove(id).map(|(path, filename)| (*id, path, filename)))
        .collect();

    Ok(ordered
        .into_par_iter()
        .map(|(photo_id, path, filename)| {
            let path_obj = Path::new(&path);
            let meta = exif::read_exif(path_obj);
            let writes_in_file = crate::exiftool::writes_in_file(path_obj);
            let write_target = if writes_in_file { "file" } else { "sidecar" };
            let sidecar_key = (!writes_in_file)
                .then(|| crate::library_sync::xmp_lookup_key(&exif::sidecar_target(path_obj).path));
            let has_xmp_lens = meta.lens_sources[0].is_some() || meta.lens_sources[1].is_some();
            PhotoLensInfo {
                photo_id,
                path,
                filename,
                lens_model: meta.lens_model,
                exif_lens: meta.lens_sources[2].clone(),
                has_xmp_lens,
                write_target,
                sidecar_key,
            }
        })
        .collect())
}

/// Inspects the current lens state of the selected photos on disk.
#[tauri::command(async)]
pub fn inspect_photo_lenses(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<PhotoLensInfo>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|e| e.to_string())?;
    inspect_lenses_in(&conn, &photo_ids)
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct LensChangeItem {
    pub photo_id: i64,
    pub lens: String,
}

#[derive(Serialize, Debug, Clone)]
pub struct UpdatedPhotoLens {
    pub photo_id: i64,
    pub path: String,
    pub lens_model: String,
    pub effective_modified: i64,
    pub modified: i64,
}

#[derive(Serialize, Debug, Clone)]
pub struct LensFailure {
    pub photo_id: i64,
    pub path: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_conflict: Option<SidecarConflict>,
}

#[derive(Serialize, Default, Debug)]
pub struct LensWriteResult {
    pub updated: Vec<UpdatedPhotoLens>,
    pub failed: Vec<LensFailure>,
    pub cancelled: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_updates: Vec<UpdatedPhotoLens>,
}

fn load_paths(conn: &Connection, items: &[LensChangeItem]) -> Result<HashMap<i64, String>, String> {
    let ids: Vec<i64> = items.iter().map(|i| i.photo_id).collect();
    let ids_json = serde_json::to_string(&ids).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, path FROM photos WHERE id IN (SELECT value FROM json_each(?1))")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([ids_json], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, path) = row.map_err(|e| e.to_string())?;
        map.insert(id, path);
    }
    Ok(map)
}

struct WriteUnit {
    members: Vec<(LensChangeItem, String)>,
}

fn process_unit(
    pool: &DbPool,
    cache_dirs: &crate::ImageCacheDirs,
    unit: WriteUnit,
    write: fn(&str, &std::sync::MutexGuard<'static, ()>, &MetadataUpdate) -> std::io::Result<()>,
) -> (Vec<UpdatedPhotoLens>, Vec<LensFailure>) {
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    let Some((first_item, first_path)) = unit.members.first().cloned() else {
        return (updated, failed);
    };
    let clean_lens = exif::clean_title(&first_item.lens).unwrap_or_default();
    let update = MetadataUpdate {
        lens: Some(clean_lens.clone()),
        ..Default::default()
    };
    let first_obj = Path::new(&first_path);
    let write_guard = crate::exiftool::path_lock(first_obj);
    let write_outcome = crate::keep_cached_images(cache_dirs, &first_path, || {
        write(&first_path, &write_guard, &update).map_err(|e| e.to_string())
    });
    drop(write_guard);

    if let Err(error) = write_outcome {
        for (item, path) in unit.members {
            failed.push(LensFailure {
                photo_id: item.photo_id,
                path,
                error: error.clone(),
                sidecar_conflict: None,
            });
        }
        return (updated, failed);
    }

    let Ok(conn) = pool.get() else {
        for (item, path) in unit.members {
            failed.push(LensFailure {
                photo_id: item.photo_id,
                path,
                error: "Connexion à la base indisponible".to_string(),
                sidecar_conflict: None,
            });
        }
        return (updated, failed);
    };

    for (index, (item, path)) in unit.members.into_iter().enumerate() {
        let path_obj = Path::new(&path);
        let guard = crate::exiftool::path_lock(path_obj);
        if index > 0 {
            crate::exiftool::record_path_write(path_obj);
        }
        let meta: ExifMetadata = exif::read_exif(path_obj);
        if let Some(message) = exif::lens_mismatch(path_obj, &clean_lens, &meta) {
            let writes_in_file = crate::exiftool::writes_in_file(path_obj);
            let sidecar_conflict = exif::detect_sidecar_conflict(path_obj, || {
                exif::lens_mismatch_for_mode(&clean_lens, &exif::read_exif_without_sidecar(path_obj), writes_in_file)
                    .is_none()
            });
            let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
            failed.push(LensFailure {
                photo_id: item.photo_id,
                path,
                error: message,
                sidecar_conflict,
            });
            drop(guard);
            continue;
        }
        let (new_size, image_modified, effective_modified) = match fs::metadata(path_obj) {
            Ok(file_meta) => {
                let sz = file_meta.len() as i64;
                let mtime = crate::library_sync::modified_millis(&file_meta);
                let eff = crate::library_sync::effective_modified_millis(path_obj, mtime);
                (sz, mtime, eff)
            }
            Err(_) => (0, 0, 0),
        };
        let previous: (i64, i64) = conn
            .query_row(
                "SELECT COALESCE(file_size, 0), COALESCE(modified, 0) FROM photos WHERE id = ?1",
                params![item.photo_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((0, 0));
        let stored = if new_size > 0 {
            let res = conn.execute(
                "UPDATE photos SET lens_model = ?1, file_size = ?2, modified = ?3, effective_modified = ?4 WHERE id = ?5",
                params![meta.lens_model, new_size, image_modified, effective_modified, item.photo_id],
            );
            if res.is_ok() {
                crate::restamp_photo_caches(&conn, item.photo_id, previous.0, previous.1, new_size, image_modified);
            }
            res
        } else {
            conn.execute(
                "UPDATE photos SET lens_model = ?1 WHERE id = ?2",
                params![meta.lens_model, item.photo_id],
            )
        };
        drop(guard);
        match stored {
            Ok(_) => updated.push(UpdatedPhotoLens {
                photo_id: item.photo_id,
                path,
                lens_model: meta.lens_model,
                effective_modified,
                modified: image_modified,
            }),
            Err(error) => {
                let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
                failed.push(LensFailure {
                    photo_id: item.photo_id,
                    path,
                    error: format!("Base de données non mise à jour : {error}"),
                    sidecar_conflict: None,
                });
            }
        }
    }
    (updated, failed)
}

pub(crate) fn run_apply_with(
    app: Option<&tauri::AppHandle>,
    pool: &DbPool,
    cache_dirs: &crate::ImageCacheDirs,
    items: Vec<LensChangeItem>,
    task_id: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    write: fn(&str, &std::sync::MutexGuard<'static, ()>, &MetadataUpdate) -> std::io::Result<()>,
) -> Result<LensWriteResult, String> {
    let _write_guard = crate::keywords::WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _priority = crate::runtime::PriorityGuard::new();
    let conn = pool.get().map_err(|e| e.to_string())?;
    let path_map = load_paths(&conn, &items)?;
    drop(conn);

    let mut result = LensWriteResult::default();
    let mut units: Vec<WriteUnit> = Vec::new();
    let mut sidecar_groups: HashMap<String, Vec<(LensChangeItem, String)>> = HashMap::new();
    let mut sidecar_order: Vec<String> = Vec::new();

    for item in items {
        let Some(path) = path_map.get(&item.photo_id).cloned() else {
            result.failed.push(LensFailure {
                photo_id: item.photo_id,
                path: String::new(),
                error: "Photo absente du catalogue".to_string(),
                sidecar_conflict: None,
            });
            continue;
        };
        let path_obj = Path::new(&path);
        if crate::exiftool::writes_in_file(path_obj) {
            units.push(WriteUnit {
                members: vec![(item, path)],
            });
        } else {
            let key = crate::library_sync::xmp_lookup_key(&exif::sidecar_target(path_obj).path);
            if !sidecar_groups.contains_key(&key) {
                sidecar_order.push(key.clone());
            }
            sidecar_groups.entry(key).or_default().push((item, path));
        }
    }

    for key in sidecar_order {
        let Some(group) = sidecar_groups.remove(&key) else { continue };
        let sig = |item: &LensChangeItem| exif::clean_title(&item.lens).unwrap_or_default();
        let first_sig = sig(&group[0].0);
        let all_match = group.iter().all(|(item, _)| sig(item) == first_sig);
        if !all_match {
            for (item, path) in group {
                result.failed.push(LensFailure {
                    photo_id: item.photo_id,
                    path,
                    error: "shared_sidecar_lens_conflict".to_string(),
                    sidecar_conflict: None,
                });
            }
        } else {
            units.push(WriteUnit { members: group });
        }
    }

    let total_photos: usize = units.iter().map(|u| u.members.len()).sum();
    let total = total_photos.max(1);
    let done = AtomicUsize::new(0);
    let cancelled = AtomicUsize::new(0);

    let thread_pool = rayon::ThreadPoolBuilder::new()
        .num_threads(3)
        .build()
        .map_err(|e| e.to_string())?;
    let unit_outcomes: Vec<(Vec<UpdatedPhotoLens>, Vec<LensFailure>)> = thread_pool.install(|| {
        units
            .into_par_iter()
            .map(|unit| {
                let count = unit.members.len();
                if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    cancelled.fetch_add(count, Ordering::SeqCst);
                    return (Vec::new(), Vec::new());
                }
                let outcome = process_unit(pool, cache_dirs, unit, write);
                let finished = done.fetch_add(count, Ordering::SeqCst) + count;
                if let (Some(handle), Some(id)) = (app, &task_id) {
                    let _ = handle.emit(
                        "scan-progress",
                        crate::ScanProgress {
                            task_id: id.clone(),
                            percent: (finished * 100 / total).min(100) as u32,
                        },
                    );
                }
                outcome
            })
            .collect()
    });

    for (u, f) in unit_outcomes {
        result.updated.extend(u);
        result.failed.extend(f);
    }
    result.cancelled = cancelled.load(Ordering::SeqCst);

    if !result.updated.is_empty() && crate::exiftool::compatible_sidecar_naming() {
        if let Ok(conn) = pool.get() {
            let mut seen_siblings: HashSet<i64> = result.updated.iter().map(|u| u.photo_id).collect();
            for item in &result.updated {
                for (sib_id, sib_path) in
                    crate::library_sync::find_shared_sidecar_siblings(&conn, Path::new(&item.path), &seen_siblings)
                {
                    seen_siblings.insert(sib_id);
                    let sib_obj = Path::new(&sib_path);
                    crate::exiftool::record_path_write(sib_obj);
                    let meta = exif::read_exif(sib_obj);
                    let (eff, mtime) = fs::metadata(sib_obj).map_or((0, 0), |f| {
                        let m = crate::library_sync::modified_millis(&f);
                        (crate::library_sync::effective_modified_millis(sib_obj, m), m)
                    });
                    if conn
                        .execute(
                            "UPDATE photos SET lens_model = ?1, effective_modified = ?2 WHERE id = ?3",
                            params![meta.lens_model, eff, sib_id],
                        )
                        .is_ok()
                    {
                        result.sibling_updates.push(UpdatedPhotoLens {
                            photo_id: sib_id,
                            path: sib_path,
                            lens_model: meta.lens_model,
                            effective_modified: eff,
                            modified: mtime,
                        });
                    }
                }
            }
        }
    }

    Ok(result)
}

/// Applies lens model changes across a batch of photos/videos.
#[tauri::command]
pub async fn apply_lens_changes(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    items: Vec<LensChangeItem>,
    task_id: Option<String>,
) -> Result<LensWriteResult, String> {
    let pool = state.pool();
    let cache_dirs = crate::ImageCacheDirs::of(&state);
    let cancel = task_id.as_deref().map(crate::scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        run_apply_with(
            Some(&app),
            &pool,
            &cache_dirs,
            items,
            worker_task_id,
            cancel,
            exif::write_metadata_locked,
        )
    })
    .await;
    if let Some(id) = &task_id {
        crate::release_scan_cancel_flag(id);
    }
    outcome.map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "tests/lens_edit.rs"]
mod tests;
