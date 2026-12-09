//! Camera (Make + Model), Lens model, and Focal length inspection, autocomplete listing, and batch editing via `ExifTool`.
//!
//! Reuses `exif::write_metadata_locked` (same atomic/recovery pipeline as keywords, rights, geolocation, and dates),
//! `keep_cached_images` + `restamp_photo_caches` (zero thumbnail/hash regeneration), and `library_sync::find_shared_sidecar_siblings`.

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tauri::{Emitter, State};

use crate::db::DbPool;
use crate::exif::{self, ExifMetadata, MetadataUpdate, SidecarConflict};
use crate::AppState;

/// Distinct gear value in the catalogue with its total photo count (unfiltered by privacy sets).
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct GearSuggestionItem {
    pub name: String,
    pub count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub make: Option<String>,
}

/// Autocomplete suggestions for a gear editor (`"lens"`, `"camera"`, or `"focal"`).
#[derive(Serialize, Debug, Default, Clone, PartialEq, Eq)]
pub struct GearSuggestions {
    pub items: Vec<GearSuggestionItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub makes: Vec<GearSuggestionItem>,
}

pub(crate) fn list_gear_suggestions_in(conn: &Connection, kind: &str) -> Result<GearSuggestions, String> {
    match kind {
        "lens" => {
            let mut stmt = conn
                .prepare(
                    "SELECT TRIM(lens_model) AS name, COUNT(*) AS cnt
                     FROM photos
                     WHERE TRIM(COALESCE(lens_model, '')) != ''
                     GROUP BY TRIM(lens_model)
                     ORDER BY cnt DESC, name COLLATE NOCASE ASC",
                )
                .map_err(|e| e.to_string())?;
            let items = stmt
                .query_map([], |row| {
                    Ok(GearSuggestionItem {
                        name: row.get(0)?,
                        count: row.get(1)?,
                        make: None,
                    })
                })
                .map_err(|e| e.to_string())?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| e.to_string())?;
            Ok(GearSuggestions { items, makes: Vec::new() })
        }
        "camera" => {
            let mut make_stmt = conn
                .prepare(
                    "SELECT TRIM(manufacturer) AS name, COUNT(*) AS cnt
                     FROM photos
                     WHERE TRIM(COALESCE(manufacturer, '')) != ''
                     GROUP BY TRIM(manufacturer)
                     ORDER BY cnt DESC, name COLLATE NOCASE ASC",
                )
                .map_err(|e| e.to_string())?;
            let makes = make_stmt
                .query_map([], |row| {
                    Ok(GearSuggestionItem {
                        name: row.get(0)?,
                        count: row.get(1)?,
                        make: None,
                    })
                })
                .map_err(|e| e.to_string())?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| e.to_string())?;

            let mut model_stmt = conn
                .prepare(
                    "SELECT TRIM(camera_model) AS model, TRIM(COALESCE(manufacturer, '')) AS make, COUNT(*) AS cnt
                     FROM photos
                     WHERE TRIM(COALESCE(camera_model, '')) != ''
                     GROUP BY TRIM(camera_model), TRIM(COALESCE(manufacturer, ''))
                     ORDER BY cnt DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows = model_stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            // Aggregate total count per model and keep the most frequent non-empty manufacturer for auto-fill.
            let mut by_model: HashMap<String, (i64, Option<(String, i64)>)> = HashMap::new();
            for row in rows {
                let (model, make, cnt) = row.map_err(|e| e.to_string())?;
                let entry = by_model.entry(model).or_insert((0, None));
                entry.0 += cnt;
                if !make.is_empty() && entry.1.as_ref().is_none_or(|(_, best)| cnt > *best) {
                    entry.1 = Some((make, cnt));
                }
            }
            let mut items: Vec<GearSuggestionItem> = by_model
                .into_iter()
                .map(|(name, (count, best_make))| GearSuggestionItem {
                    name,
                    count,
                    make: best_make.map(|(m, _)| m),
                })
                .collect();
            items.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            Ok(GearSuggestions { items, makes })
        }
        "focal" => {
            let mut stmt = conn
                .prepare(
                    "SELECT focal_length, COUNT(*) AS cnt
                     FROM photos
                     WHERE TRIM(COALESCE(focal_length, '')) != ''
                     GROUP BY focal_length",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
                .map_err(|e| e.to_string())?;
            // Group by rounded mm*100 key so "50 mm" and "50.0 mm" merge cleanly and "0 mm" is dropped.
            let mut by_mm: BTreeMap<i64, (String, i64)> = BTreeMap::new();
            for row in rows {
                let (raw, cnt) = row.map_err(|e| e.to_string())?;
                let Some(mm) = exif::parse_focal_mm(&raw) else { continue };
                let key = (mm * 100.0).round() as i64;
                let entry = by_mm.entry(key).or_insert_with(|| (exif::format_focal_mm(mm), 0));
                entry.1 += cnt;
            }
            let mut items: Vec<(i64, GearSuggestionItem)> = by_mm
                .into_iter()
                .map(|(key, (name, count))| (key, GearSuggestionItem { name, count, make: None }))
                .collect();
            items.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
            Ok(GearSuggestions {
                items: items.into_iter().map(|(_, item)| item).collect(),
                makes: Vec::new(),
            })
        }
        _ => Err("invalid_kind".to_string()),
    }
}

/// Lists distinct non-empty gear values across the whole catalogue with their counts.
#[tauri::command(async)]
pub fn get_gear_suggestions(state: State<'_, AppState>, kind: String) -> Result<GearSuggestions, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|e| e.to_string())?;
    list_gear_suggestions_in(&conn, &kind)
}

/// Disk-inspected camera, lens, and focal length state of a single photo.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PhotoGearInfo {
    pub photo_id: i64,
    pub path: String,
    pub filename: String,
    pub manufacturer: String,
    pub camera_model: String,
    pub lens_model: String,
    pub focal_length: String,
    pub exif_make: Option<String>,
    pub exif_model: Option<String>,
    pub exif_lens: Option<String>,
    pub exif_focal: Option<String>,
    pub has_xmp_make: bool,
    pub has_xmp_model: bool,
    pub has_xmp_lens: bool,
    pub has_xmp_focal: bool,
    /// `"file"` (JPEG/HEIC in normal mode) or `"sidecar"`.
    pub write_target: &'static str,
    /// Normalized target sidecar path key when `write_target == "sidecar"`, for shared-sidecar conflict checks.
    pub sidecar_key: Option<String>,
}

pub(crate) fn inspect_gear_in(conn: &Connection, photo_ids: &[i64]) -> Result<Vec<PhotoGearInfo>, String> {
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
            PhotoGearInfo {
                photo_id,
                path,
                filename,
                manufacturer: meta.manufacturer,
                camera_model: meta.camera_model,
                lens_model: meta.lens_model,
                focal_length: meta.focal_length,
                exif_make: meta.camera_make_sources[1].clone(),
                exif_model: meta.camera_model_sources[1].clone(),
                exif_lens: meta.lens_sources[2].clone(),
                exif_focal: meta.focal_sources[1].clone(),
                has_xmp_make: meta.camera_make_sources[0].is_some(),
                has_xmp_model: meta.camera_model_sources[0].is_some(),
                has_xmp_lens: meta.lens_sources[0].is_some() || meta.lens_sources[1].is_some(),
                has_xmp_focal: meta.focal_sources[0].is_some(),
                write_target,
                sidecar_key,
            }
        })
        .collect())
}

/// Inspects the current camera, lens, and focal length state of the selected photos on disk.
#[tauri::command(async)]
pub fn inspect_photo_gear(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<PhotoGearInfo>, String> {
    let pool = state.pool();
    let conn = pool.get().map_err(|e| e.to_string())?;
    inspect_gear_in(&conn, &photo_ids)
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GearChangeItem {
    pub photo_id: i64,
    #[serde(default)]
    pub camera_make: Option<String>,
    #[serde(default)]
    pub camera_model: Option<String>,
    #[serde(default)]
    pub lens: Option<String>,
    #[serde(default)]
    pub focal_length: Option<String>,
}

impl GearChangeItem {
    fn to_update(&self) -> MetadataUpdate {
        MetadataUpdate {
            camera_make: self.camera_make.as_deref().map(|s| exif::clean_title(s).unwrap_or_default()),
            camera_model: self.camera_model.as_deref().map(|s| exif::clean_title(s).unwrap_or_default()),
            lens: self.lens.as_deref().map(|s| exif::clean_title(s).unwrap_or_default()),
            focal_length: self.focal_length.as_deref().map(|s| {
                let t = s.trim();
                if t.is_empty() {
                    String::new()
                } else {
                    exif::parse_focal_mm(t).map(exif::format_focal_exiftool).unwrap_or_default()
                }
            }),
            ..Default::default()
        }
    }

    fn write_signature(&self) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
        let u = self.to_update();
        (u.camera_make, u.camera_model, u.lens, u.focal_length)
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct UpdatedPhotoGear {
    pub photo_id: i64,
    pub path: String,
    pub manufacturer: String,
    pub camera_model: String,
    pub lens_model: String,
    pub focal_length: String,
    pub effective_modified: i64,
    pub modified: i64,
}

#[derive(Serialize, Debug, Clone)]
pub struct GearFailure {
    pub photo_id: i64,
    pub path: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_conflict: Option<SidecarConflict>,
}

#[derive(Serialize, Default, Debug)]
pub struct GearWriteResult {
    pub updated: Vec<UpdatedPhotoGear>,
    pub failed: Vec<GearFailure>,
    pub cancelled: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_updates: Vec<UpdatedPhotoGear>,
}

fn validate_items(items: &[GearChangeItem]) -> Result<(), String> {
    for item in items {
        if let Some(focal) = &item.focal_length {
            let trimmed = focal.trim();
            if !trimmed.is_empty() && exif::parse_focal_mm(trimmed).is_none() {
                return Err("invalid_focal_length".to_string());
            }
        }
    }
    Ok(())
}

fn load_paths(conn: &Connection, items: &[GearChangeItem]) -> Result<HashMap<i64, String>, String> {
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
    members: Vec<(GearChangeItem, String)>,
}

fn process_unit(
    pool: &DbPool,
    cache_dirs: &crate::ImageCacheDirs,
    unit: WriteUnit,
    write: fn(&str, &std::sync::MutexGuard<'static, ()>, &MetadataUpdate) -> std::io::Result<()>,
) -> (Vec<UpdatedPhotoGear>, Vec<GearFailure>) {
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    let Some((first_item, first_path)) = unit.members.first().cloned() else {
        return (updated, failed);
    };
    let update = first_item.to_update();
    let first_obj = Path::new(&first_path);
    let write_guard = crate::exiftool::path_lock(first_obj);
    let write_outcome = crate::keep_cached_images(cache_dirs, &first_path, || {
        write(&first_path, &write_guard, &update).map_err(|e| e.to_string())
    });
    drop(write_guard);

    if let Err(error) = write_outcome {
        for (item, path) in unit.members {
            failed.push(GearFailure {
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
            failed.push(GearFailure {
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
        if let Some(message) = exif::gear_mismatch(path_obj, &update, &meta) {
            let writes_in_file = crate::exiftool::writes_in_file(path_obj);
            let sidecar_conflict = exif::detect_sidecar_conflict(path_obj, || {
                exif::gear_mismatch_for_mode(&update, &exif::read_exif_without_sidecar(path_obj), writes_in_file)
                    .is_none()
            });
            let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
            failed.push(GearFailure {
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
                "UPDATE photos SET manufacturer = ?1, camera_model = ?2, lens_model = ?3, focal_length = ?4, file_size = ?5, modified = ?6, effective_modified = ?7 WHERE id = ?8",
                params![meta.manufacturer, meta.camera_model, meta.lens_model, meta.focal_length, new_size, image_modified, effective_modified, item.photo_id],
            );
            if res.is_ok() {
                crate::restamp_photo_caches(&conn, item.photo_id, previous.0, previous.1, new_size, image_modified);
            }
            res
        } else {
            conn.execute(
                "UPDATE photos SET manufacturer = ?1, camera_model = ?2, lens_model = ?3, focal_length = ?4 WHERE id = ?5",
                params![meta.manufacturer, meta.camera_model, meta.lens_model, meta.focal_length, item.photo_id],
            )
        };
        drop(guard);
        match stored {
            Ok(_) => updated.push(UpdatedPhotoGear {
                photo_id: item.photo_id,
                path,
                manufacturer: meta.manufacturer,
                camera_model: meta.camera_model,
                lens_model: meta.lens_model,
                focal_length: meta.focal_length,
                effective_modified,
                modified: image_modified,
            }),
            Err(error) => {
                let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
                failed.push(GearFailure {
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
    items: Vec<GearChangeItem>,
    task_id: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
    write: fn(&str, &std::sync::MutexGuard<'static, ()>, &MetadataUpdate) -> std::io::Result<()>,
) -> Result<GearWriteResult, String> {
    validate_items(&items)?;
    let _write_guard = crate::keywords::WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _priority = crate::runtime::PriorityGuard::new();
    let conn = pool.get().map_err(|e| e.to_string())?;
    let path_map = load_paths(&conn, &items)?;
    drop(conn);

    let mut result = GearWriteResult::default();
    let mut units: Vec<WriteUnit> = Vec::new();
    let mut sidecar_groups: HashMap<String, Vec<(GearChangeItem, String)>> = HashMap::new();
    let mut sidecar_order: Vec<String> = Vec::new();

    for item in items {
        let Some(path) = path_map.get(&item.photo_id).cloned() else {
            result.failed.push(GearFailure {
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
        let first_sig = group[0].0.write_signature();
        let all_match = group.iter().all(|(item, _)| item.write_signature() == first_sig);
        if !all_match {
            for (item, path) in group {
                result.failed.push(GearFailure {
                    photo_id: item.photo_id,
                    path,
                    error: "shared_sidecar_gear_conflict".to_string(),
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
    let unit_outcomes: Vec<(Vec<UpdatedPhotoGear>, Vec<GearFailure>)> = thread_pool.install(|| {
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
                            "UPDATE photos SET manufacturer = ?1, camera_model = ?2, lens_model = ?3, focal_length = ?4, effective_modified = ?5 WHERE id = ?6",
                            params![meta.manufacturer, meta.camera_model, meta.lens_model, meta.focal_length, eff, sib_id],
                        )
                        .is_ok()
                    {
                        result.sibling_updates.push(UpdatedPhotoGear {
                            photo_id: sib_id,
                            path: sib_path,
                            manufacturer: meta.manufacturer,
                            camera_model: meta.camera_model,
                            lens_model: meta.lens_model,
                            focal_length: meta.focal_length,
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

/// Applies camera, lens, and/or focal length changes across a batch of photos/videos.
#[tauri::command]
pub async fn apply_gear_changes(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    items: Vec<GearChangeItem>,
    task_id: Option<String>,
) -> Result<GearWriteResult, String> {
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
#[path = "tests/gear_edit.rs"]
mod tests;
