//! Shooting, digitization, and modification date editing via `ExifTool`.
//!
//! Reuses `exif::write_metadata_locked` (same atomic/recovery pipeline as keywords, rights, and geolocation),
//! `keep_cached_images` + `restamp_photo_caches` (zero thumbnail/hash regeneration), and `library_sync::find_shared_sidecar_siblings`.

use chrono::{FixedOffset, Local, NaiveDateTime, TimeZone};
use rayon::prelude::*;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, State};

use crate::db::DbPool;
use crate::exif::{self, DateEdit, ExifMetadata, MetadataUpdate, SidecarConflict};
use crate::AppState;

/// Reads the UTC offset (`"+HH:MM"` / `"-HH:MM"`) of a single photo on demand for the Info panel.
#[tauri::command(async)]
pub fn get_photo_date_offset(path: String) -> Option<String> {
    exif::read_exif(Path::new(&path)).date_offset
}

/// Disk-inspected date state of a single photo, returned to the Date Edit modal.
#[derive(Serialize, Debug)]
pub struct PhotoDateInfo {
    pub photo_id: i64,
    pub path: String,
    pub filename: String,
    pub date_taken: String,
    pub date_offset: Option<String>,
    pub is_video: bool,
    pub video_has_xmp_date: bool,
    pub digitized_date: Option<String>,
    pub digitized_offset: Option<String>,
    pub modify_date: Option<String>,
    pub modify_offset: Option<String>,
    pub file_created_ms: i64,
    pub file_modified_ms: i64,
    /// `"file"` (JPEG/HEIC in normal mode) or `"sidecar"`.
    pub write_target: &'static str,
    /// Normalized target sidecar path key when `write_target == "sidecar"`, for shared-sidecar conflict checks.
    pub sidecar_key: Option<String>,
}

fn system_time_to_millis(time: std::io::Result<SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// Reads `IFD0:DateTime` (`ModifyDate`) and `ExifIFD:OffsetTime` (`0x9010`) from EXIF, or `xmp:ModifyDate` from XMP.
fn read_modify_date(path: &Path) -> (Option<String>, Option<String>) {
    let sidecar_only = crate::exiftool::sidecar_only();
    let sidecar_xml = exif::read_sidecar(path);
    let xmp_xml = if sidecar_only && sidecar_xml.is_some() {
        sidecar_xml
    } else {
        exif::read_embedded_xmp(path).or(sidecar_xml)
    };
    let xmp_modify = xmp_xml
        .as_deref()
        .and_then(|xml| extract_xmp_date_tag(xml, "xmp:ModifyDate"));
    if sidecar_only && xmp_modify.is_some() {
        return (xmp_modify.as_ref().map(|(d, _)| d.clone()), xmp_modify.and_then(|(_, o)| o));
    }
    if !crate::video::is_video_path(path) {
        let mut exif_modify: Option<(String, Option<String>)> = None;
        for source in crate::thumbnails::read_exif_sources(path) {
            if let Some(raw) = exif::read_exif_ascii(&source, ::exif::Tag::DateTime) {
                if let Some((dt, embedded_off)) = exif::parse_metadata_date(&raw) {
                    let offset = exif::read_exif_ascii(&source, ::exif::Tag(::exif::Context::Exif, 0x9010))
                        .and_then(|o| exif::normalize_offset(&o))
                        .or(embedded_off);
                    exif_modify = Some((dt, offset));
                }
            }
        }
        if let Some((dt, off)) = xmp_modify.or(exif_modify) {
            return (Some(dt), off);
        }
    } else if let Some((dt, off)) = xmp_modify {
        return (Some(dt), off);
    }
    (None, None)
}

fn extract_xmp_date_tag(xml: &str, name: &str) -> Option<(String, Option<String>)> {
    let lower = xml.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(&needle) {
        let start = from + rel;
        let after = start + needle.len();
        from = after;
        let before_ok = start == 0 || !xml.as_bytes()[start - 1].is_ascii_alphanumeric();
        let after_ok = xml
            .as_bytes()
            .get(after)
            .is_some_and(|b| *b == b'=' || *b == b'>' || b.is_ascii_whitespace());
        if !before_ok || !after_ok {
            continue;
        }
        let tail = xml[after..].trim_start();
        if let Some(rest) = tail.strip_prefix('=') {
            let val = rest.trim_start();
            if let Some(quote) = val.chars().next().filter(|c| *c == '"' || *c == '\'') {
                if let Some(end) = val[1..].find(quote) {
                    return exif::parse_metadata_date(&exif::decode_xml_entities(&val[1..1 + end]));
                }
            }
        } else if let Some(open_end) = tail.find('>') {
            let val = tail[open_end + 1..].trim_start();
            if let Some(end) = val.find('<') {
                return exif::parse_metadata_date(&exif::decode_xml_entities(val[..end].trim()));
            }
        }
    }
    None
}

/// Inspects the current date/offset/file-timestamp state of the selected photos on disk.
#[tauri::command(async)]
pub fn inspect_photo_dates(state: State<'_, AppState>, photo_ids: Vec<i64>) -> Result<Vec<PhotoDateInfo>, String> {
    if photo_ids.is_empty() {
        return Ok(Vec::new());
    }
    let conn = state.pool().get().map_err(|e| e.to_string())?;
    let ids_json = serde_json::to_string(&photo_ids).map_err(|e| e.to_string())?;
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
        .into_iter()
        .filter_map(|id| by_id.remove(&id).map(|(path, filename)| (id, path, filename)))
        .collect();

    Ok(ordered
        .into_par_iter()
        .map(|(photo_id, path, filename)| {
            let path_obj = Path::new(&path);
            let meta = exif::read_exif(path_obj);
            let is_video = crate::video::is_video_path(path_obj);
            let video_has_xmp_date = is_video && exif::read_video_xmp_date(path_obj).is_some();
            let digitized = meta.date_sources[2]
                .clone()
                .or_else(|| meta.date_sources[4].clone());
            let (digitized_date, digitized_offset) = match digitized {
                Some((d, o)) => (Some(d), o),
                None => (None, None),
            };
            let (modify_date, modify_offset) = read_modify_date(path_obj);
            let (file_created_ms, file_modified_ms) = fs::metadata(path_obj).map_or((0, 0), |m| {
                (system_time_to_millis(m.created()), system_time_to_millis(m.modified()))
            });
            let writes_in_file = crate::exiftool::writes_in_file(path_obj);
            let write_target = if writes_in_file { "file" } else { "sidecar" };
            let sidecar_key = if !writes_in_file {
                Some(crate::library_sync::xmp_lookup_key(&exif::sidecar_target(path_obj).path))
            } else {
                None
            };
            PhotoDateInfo {
                photo_id,
                path,
                filename,
                date_taken: meta.date_taken,
                date_offset: meta.date_offset,
                is_video,
                video_has_xmp_date,
                digitized_date,
                digitized_offset,
                modify_date,
                modify_offset,
                file_created_ms,
                file_modified_ms,
                write_target,
                sidecar_key,
            }
        })
        .collect())
}

/// One absolute date-write instruction sent by the frontend (planning or Undo).
/// For string fields: `None` = untouched (or follow default), `Some("")` = clear tag, `Some(val)` = write `val`.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DateChangeItem {
    pub photo_id: i64,
    /// Target shooting date (`"YYYY-MM-DD HH:MM:SS"`), or `None` to erase date tags (Undo).
    pub target_date: Option<String>,
    /// `None` = leave offset untouched; `Some("")` = clear offset; `Some("+02:00")` = set offset.
    pub target_offset: Option<String>,
    pub write_digitized: bool,
    pub write_modify: bool,
    #[serde(default)]
    pub sync_file_mtime: bool,
    /// Exact original digitized/modify values used by Undo (`Some("")` clears, `Some(dt)` restores, `None` follows `write_*`).
    #[serde(default)]
    pub digitized_override: Option<String>,
    #[serde(default)]
    pub digitized_offset_override: Option<String>,
    #[serde(default)]
    pub modify_override: Option<String>,
    #[serde(default)]
    pub modify_offset_override: Option<String>,
    /// Exact original OS `mtime` (ms) used by Undo when `sync_file_mtime` was enabled.
    #[serde(default)]
    pub restore_mtime_ms: Option<i64>,
}

#[derive(Serialize, Debug)]
pub struct UpdatedPhotoDate {
    pub photo_id: i64,
    pub path: String,
    pub date_taken: String,
    pub date_offset: Option<String>,
    pub effective_modified: i64,
    pub modified: i64,
}

#[derive(Serialize, Debug)]
pub struct DateFailure {
    pub photo_id: i64,
    pub path: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar_conflict: Option<SidecarConflict>,
}

#[derive(Serialize, Debug, Default)]
pub struct DateWriteResult {
    pub updated: Vec<UpdatedPhotoDate>,
    pub failed: Vec<DateFailure>,
    pub cancelled: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_updates: Vec<UpdatedPhotoDate>,
}

fn decode_opt_override(val: &Option<String>) -> Option<Option<String>> {
    val.as_ref().map(|s| (!s.is_empty()).then(|| s.clone()))
}

impl DateChangeItem {
    fn to_date_edit(&self) -> DateEdit {
        DateEdit {
            date_taken: self.target_date.clone(),
            offset: decode_opt_override(&self.target_offset),
            write_digitized: self.write_digitized,
            write_modify: self.write_modify,
            digitized_override: decode_opt_override(&self.digitized_override),
            digitized_offset_override: decode_opt_override(&self.digitized_offset_override),
            modify_override: decode_opt_override(&self.modify_override),
            modify_offset_override: decode_opt_override(&self.modify_offset_override),
        }
    }

    fn write_signature(&self) -> (
        &Option<String>,
        &Option<String>,
        bool,
        bool,
        &Option<String>,
        &Option<String>,
        &Option<String>,
        &Option<String>,
    ) {
        (
            &self.target_date,
            &self.target_offset,
            self.write_digitized,
            self.write_modify,
            &self.digitized_override,
            &self.digitized_offset_override,
            &self.modify_override,
            &self.modify_offset_override,
        )
    }
}

fn validate_optional_date(label: &str, value: Option<&str>) -> Result<(), String> {
    if let Some(raw) = value.filter(|s| !s.is_empty()) {
        let Some((normalized, _)) = exif::parse_metadata_date(raw) else {
            return Err(format!("Date invalide ({label}) : {raw}"));
        };
        if normalized != raw {
            return Err(format!("Format de date invalide ({label}) : {raw}"));
        }
    }
    Ok(())
}

fn validate_optional_offset(label: &str, value: Option<&str>) -> Result<(), String> {
    if let Some(raw) = value.filter(|s| !s.is_empty()) {
        let Some(normalized) = exif::normalize_offset(raw) else {
            return Err(format!("Fuseau horaire invalide ({label}) : {raw}"));
        };
        if normalized != raw {
            return Err(format!("Format de fuseau invalide ({label}) : {raw}"));
        }
    }
    Ok(())
}

fn validate_items(items: &[DateChangeItem]) -> Result<(), String> {
    for item in items {
        validate_optional_date("target_date", item.target_date.as_deref())?;
        validate_optional_offset("target_offset", item.target_offset.as_deref())?;
        validate_optional_date("digitized_override", item.digitized_override.as_deref())?;
        validate_optional_offset("digitized_offset_override", item.digitized_offset_override.as_deref())?;
        validate_optional_date("modify_override", item.modify_override.as_deref())?;
        validate_optional_offset("modify_offset_override", item.modify_offset_override.as_deref())?;
    }
    Ok(())
}

fn target_system_time(item: &DateChangeItem) -> Result<Option<SystemTime>, String> {
    if let Some(ms) = item.restore_mtime_ms {
        if ms <= 0 {
            return Ok(None);
        }
        return Ok(Some(UNIX_EPOCH + Duration::from_millis(ms as u64)));
    }
    if !item.sync_file_mtime {
        return Ok(None);
    }
    let Some(dt_str) = &item.target_date else {
        return Ok(None);
    };
    let naive = NaiveDateTime::parse_from_str(dt_str, "%Y-%m-%d %H:%M:%S")
        .map_err(|e| format!("Date invalide pour mtime : {e}"))?;
    let utc_secs = if let Some(off_str) = item.target_offset.as_deref().filter(|s| !s.is_empty()) {
        let sign = if off_str.starts_with('-') { -1 } else { 1 };
        let hh: i32 = off_str[1..3].parse().unwrap_or(0);
        let mm: i32 = off_str[4..6].parse().unwrap_or(0);
        let offset = FixedOffset::east_opt(sign * (hh * 3600 + mm * 60))
            .ok_or_else(|| format!("Fuseau horaire invalide : {off_str}"))?;
        offset
            .from_local_datetime(&naive)
            .single()
            .ok_or_else(|| "Date ambiguë pour mtime".to_string())?
            .timestamp()
    } else {
        Local
            .from_local_datetime(&naive)
            .earliest()
            .or_else(|| Local.from_local_datetime(&naive).latest())
            .ok_or_else(|| "Date locale invalide pour mtime".to_string())?
            .timestamp()
    };
    if utc_secs < 0 {
        return Err("Date antérieure à 1970 non prise en charge pour la date système du fichier".to_string());
    }
    Ok(Some(UNIX_EPOCH + Duration::from_secs(utc_secs as u64)))
}

fn apply_file_mtime(path: &Path, time: SystemTime) -> Result<(), String> {
    let link_meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if link_meta.file_type().is_symlink() {
        return Err(format!("Modification refusée sur un lien symbolique : {}", path.display()));
    }
    if link_meta.permissions().readonly() {
        return Err(format!("Fichier en lecture seule : {}", path.display()));
    }
    let file = fs::OpenOptions::new().write(true).open(path).map_err(|e| e.to_string())?;
    file.set_modified(time).map_err(|e| format!("Date système du fichier non mise à jour : {e}"))?;
    Ok(())
}

/// Checks read-back metadata against the requested `DateChangeItem`. Returns `None` when matching.
pub(crate) fn date_mismatch(path: &Path, item: &DateChangeItem, meta: &ExifMetadata) -> Option<String> {
    match &item.target_date {
        Some(expected_date) => {
            if meta.date_taken != *expected_date {
                return Some(format!(
                    "Date relue « {} » au lieu de « {expected_date} »",
                    meta.date_taken
                ));
            }
            match item.target_offset.as_deref() {
                Some("") => {
                    if meta.date_offset.is_some() {
                        return Some(format!(
                            "Fuseau encore présent après suppression (« {} »)",
                            meta.date_offset.as_deref().unwrap_or("")
                        ));
                    }
                }
                Some(expected_off) => {
                    if meta.date_offset.as_deref() != Some(expected_off) {
                        return Some(format!(
                            "Fuseau relu « {} » au lieu de « {expected_off} »",
                            meta.date_offset.as_deref().unwrap_or("")
                        ));
                    }
                }
                None => {}
            }
            None
        }
        None => {
            if crate::video::is_video_path(path) {
                if exif::read_video_xmp_date(path).is_some() {
                    return Some("La date XMP de la vidéo est encore présente".to_string());
                }
            } else if !meta.date_taken.is_empty() {
                return Some(format!("La date « {} » est encore présente", meta.date_taken));
            }
            None
        }
    }
}

fn load_paths(conn: &rusqlite::Connection, items: &[DateChangeItem]) -> Result<HashMap<i64, String>, String> {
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
    /// When `Some`, this is a sidecar-sharing group: only the first member invokes ExifTool.
    members: Vec<(DateChangeItem, String)>,
}

fn process_unit(
    pool: &DbPool,
    cache_dirs: &crate::ImageCacheDirs,
    unit: WriteUnit,
) -> (Vec<UpdatedPhotoDate>, Vec<DateFailure>) {
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    let Some((first_item, first_path)) = unit.members.first().cloned() else {
        return (updated, failed);
    };
    let first_obj = Path::new(&first_path);
    let write_guard = crate::exiftool::path_lock(first_obj);
    let update = MetadataUpdate {
        date: Some(first_item.to_date_edit()),
        ..Default::default()
    };
    let mtime_res = target_system_time(&first_item);
    let write_outcome = match mtime_res {
        Err(error) => Err(error),
        Ok(first_mtime) => crate::keep_cached_images(cache_dirs, &first_path, || {
            exif::write_metadata_locked(&first_path, &write_guard, &update).map_err(|e| e.to_string())?;
            if let Some(sys_time) = first_mtime {
                apply_file_mtime(first_obj, sys_time)?;
            }
            Ok(())
        }),
    };

    if let Err(error) = write_outcome {
        for (item, path) in unit.members {
            failed.push(DateFailure {
                photo_id: item.photo_id,
                path,
                error: error.clone(),
                sidecar_conflict: None,
            });
        }
        return (updated, failed);
    }
    drop(write_guard);

    let Ok(conn) = pool.get() else {
        for (item, path) in unit.members {
            failed.push(DateFailure {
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
            // Secondary member of a shared sidecar group: sidecar is already written, apply mtime if requested.
            crate::exiftool::record_path_write(path_obj);
            if let Ok(Some(sys_time)) = target_system_time(&item) {
                let _ = crate::keep_cached_images(cache_dirs, &path, || apply_file_mtime(path_obj, sys_time));
            }
        }
        let meta = exif::read_exif(path_obj);
        if let Some(message) = date_mismatch(path_obj, &item, &meta) {
            let sidecar_conflict = exif::detect_sidecar_conflict(path_obj, || {
                date_mismatch(path_obj, &item, &exif::read_exif_without_sidecar(path_obj)).is_none()
            });
            let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
            failed.push(DateFailure {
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
                "UPDATE photos SET date_taken = ?1, file_size = ?2, modified = ?3, effective_modified = ?4 WHERE id = ?5",
                params![meta.date_taken, new_size, image_modified, effective_modified, item.photo_id],
            );
            if res.is_ok() {
                crate::restamp_photo_caches(&conn, item.photo_id, previous.0, previous.1, new_size, image_modified);
            }
            res
        } else {
            conn.execute(
                "UPDATE photos SET date_taken = ?1 WHERE id = ?2",
                params![meta.date_taken, item.photo_id],
            )
        };
        drop(guard);
        match stored {
            Ok(_) => updated.push(UpdatedPhotoDate {
                photo_id: item.photo_id,
                path,
                date_taken: meta.date_taken,
                date_offset: meta.date_offset,
                effective_modified,
                modified: image_modified,
            }),
            Err(error) => {
                let _ = conn.execute("UPDATE photos SET file_size = -1 WHERE id = ?1", params![item.photo_id]);
                failed.push(DateFailure {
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

pub(crate) fn run_apply(
    app: Option<&tauri::AppHandle>,
    pool: &DbPool,
    cache_dirs: &crate::ImageCacheDirs,
    items: Vec<DateChangeItem>,
    task_id: Option<String>,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<DateWriteResult, String> {
    validate_items(&items)?;
    let _write_guard = crate::keywords::WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let conn = pool.get().map_err(|e| e.to_string())?;
    let path_map = load_paths(&conn, &items)?;
    drop(conn);

    let mut result = DateWriteResult::default();
    let mut units: Vec<WriteUnit> = Vec::new();
    let mut sidecar_groups: HashMap<String, Vec<(DateChangeItem, String)>> = HashMap::new();
    let mut sidecar_order: Vec<String> = Vec::new();

    for item in items {
        let Some(path) = path_map.get(&item.photo_id).cloned() else {
            result.failed.push(DateFailure {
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
                result.failed.push(DateFailure {
                    photo_id: item.photo_id,
                    path,
                    error: "shared_sidecar_date_conflict".to_string(),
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
    let unit_outcomes: Vec<(Vec<UpdatedPhotoDate>, Vec<DateFailure>)> = thread_pool.install(|| {
        units
            .into_par_iter()
            .map(|unit| {
                let count = unit.members.len();
                if cancel.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                    cancelled.fetch_add(count, Ordering::SeqCst);
                    return (Vec::new(), Vec::new());
                }
                let outcome = process_unit(pool, cache_dirs, unit);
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
                            "UPDATE photos SET date_taken = ?1, effective_modified = ?2 WHERE id = ?3",
                            params![meta.date_taken, eff, sib_id],
                        )
                        .is_ok()
                    {
                        result.sibling_updates.push(UpdatedPhotoDate {
                            photo_id: sib_id,
                            path: sib_path,
                            date_taken: meta.date_taken,
                            date_offset: meta.date_offset,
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

/// Applies absolute date/time changes (and optional `mtime` sync) across a batch of photos.
#[tauri::command]
pub async fn apply_date_changes(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    items: Vec<DateChangeItem>,
    task_id: Option<String>,
) -> Result<DateWriteResult, String> {
    let pool = state.pool();
    let cache_dirs = crate::ImageCacheDirs::of(&state);
    let cancel = task_id.as_deref().map(crate::scan_cancel_flag);
    let worker_task_id = task_id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        run_apply(Some(&app), &pool, &cache_dirs, items, worker_task_id, cancel)
    })
    .await;
    if let Some(id) = &task_id {
        crate::release_scan_cancel_flag(id);
    }
    outcome.map_err(|error| error.to_string())?
}

#[cfg(test)]
#[path = "tests/date_edit.rs"]
mod tests;
