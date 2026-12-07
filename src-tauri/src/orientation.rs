//! Lossless rotation: only the orientation tag changes, never the image data (no decoding, no recompression).
//!
//! Orientation values (EXIF 0x0112 and XMP `tiff:Orientation`, 1 to 8) describe how the stored pixels must be turned to be displayed.
//! Each one is seen here as "mirror (optional), then turn clockwise by a number of quarter turns", which makes composing them simple:
//! 1 = none, 6 = 90° clockwise, 3 = 180°, 8 = 90° counterclockwise; 2, 7, 4, 5 = the same four turns after a horizontal mirror.
//!
//! Where the value is read and written (same targets as the other metadata, see exif.rs):
//! - JPEG: EXIF `Orientation` and XMP `tiff:Orientation` of the file. `ExifTool` writes both; the internal writer writes the XMP only, so
//!   which one wins at reading follows the "ignore EXIF metadata" option of the internal writer (`exiftool::skip_exif_metadata`).
//! - RAW, PNG, WebP…: XMP `tiff:Orientation` of the sidecar, which wins over the EXIF of the file (never modified).
//! - HEIC / HEIF, videos: not rotatable (the HEIF container carries its own rotation, which the EXIF tag must not override).

use std::path::Path;

/// Mirror flag and clockwise quarter turns of an orientation (unknown values count as 1).
fn parts(orientation: u32) -> (bool, u32) {
    match orientation {
        6 => (false, 1),
        3 => (false, 2),
        8 => (false, 3),
        2 => (true, 0),
        7 => (true, 1),
        4 => (true, 2),
        5 => (true, 3),
        _ => (false, 0),
    }
}

fn from_parts(mirrored: bool, turns: u32) -> u32 {
    match (mirrored, turns % 4) {
        (false, 0) => 1,
        (false, 1) => 6,
        (false, 2) => 3,
        (false, _) => 8,
        (true, 0) => 2,
        (true, 1) => 7,
        (true, 2) => 4,
        (true, _) => 5,
    }
}

/// Orientation that applies `first`, then `then`. A mirror reverses the direction of the turns made before it.
pub(crate) fn compose(first: u32, then: u32) -> u32 {
    let (first_mirror, first_turns) = parts(first);
    let (then_mirror, then_turns) = parts(then);
    let turns = if then_mirror { then_turns + 4 - first_turns } else { then_turns + first_turns };
    from_parts(first_mirror ^ then_mirror, turns)
}

/// Orientation that undoes `orientation`.
pub(crate) fn inverse(orientation: u32) -> u32 {
    let (mirrored, turns) = parts(orientation);
    // A mirrored orientation is its own inverse; a plain turn is undone by the opposite turn.
    if mirrored { orientation_or_one(orientation) } else { from_parts(false, 4 - turns) }
}

fn orientation_or_one(orientation: u32) -> u32 {
    if (1..=8).contains(&orientation) { orientation } else { 1 }
}

/// `orientation` turned on screen by `quarter_turns` (positive: clockwise, negative: counterclockwise).
pub(crate) fn rotate(orientation: u32, quarter_turns: i32) -> u32 {
    let turn = from_parts(false, quarter_turns.rem_euclid(4) as u32);
    compose(orientation_or_one(orientation), turn)
}

/// How the orientation of a file is stored, by format (see the module comment).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Jpeg,
    Raw,
    /// Other image formats: the sidecar carries the orientation.
    Sidecar,
    /// HEIC / HEIF and videos: never rotated by a tag.
    Fixed,
}

pub(crate) fn kind_of(path: &Path) -> Kind {
    if crate::video::is_video_path(path) || crate::heif::is_heif_path(path) { return Kind::Fixed; }
    if crate::thumbnails::is_raw_path(path) { return Kind::Raw; }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    if matches!(extension.as_str(), "jpg" | "jpeg") { Kind::Jpeg } else { Kind::Sidecar }
}

/// True for the files the rotation applies to.
pub(crate) fn is_rotatable(path: &Path) -> bool {
    kind_of(path) != Kind::Fixed
}

/// Checks if rotating `source` via a shared `photo.xmp` sidecar would mis-orient a same-stem sibling in the same folder
/// whose native EXIF orientation differs (a single `tiff:Orientation` tag cannot orient both files correctly).
pub(crate) fn shared_sidecar_exif_conflict(source: &Path) -> Option<String> {
    shared_sidecar_exif_conflict_for_mode(
        source,
        crate::exiftool::sidecar_only(),
        crate::exiftool::compatible_sidecar_naming(),
    )
}

pub(crate) fn shared_sidecar_exif_conflict_for_mode(
    source: &Path,
    sidecar_only: bool,
    compatible_naming: bool,
) -> Option<String> {
    if !compatible_naming || !is_rotatable(source) {
        return None;
    }
    let ext = source.extension().and_then(|v| v.to_str()).unwrap_or_default().to_ascii_lowercase();
    let writes_in_file = !sidecar_only && matches!(ext.as_str(), "jpg" | "jpeg" | "heic" | "heif" | "hif");
    if writes_in_file {
        return None;
    }
    let parent = source.parent()?;
    let src_stem = source.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let src_name = source.file_name()?.to_string_lossy().to_ascii_lowercase();
    let src_exif = crate::thumbnails::exif_orientation(source).unwrap_or(1);
    let entries = std::fs::read_dir(parent).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !crate::library_sync::is_photo_file(&path) || !is_rotatable(&path) {
            continue;
        }
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().to_ascii_lowercase()) else { continue; };
        if name == src_name {
            continue;
        }
        let Some(stem) = path.file_stem().map(|v| v.to_string_lossy().to_ascii_lowercase()) else { continue; };
        if stem != src_stem {
            continue;
        }
        let sib_exif_opt = crate::thumbnails::exif_orientation(&path);
        let sib_uses_sidecar_orientation = sidecar_only || kind_of(&path) != Kind::Jpeg || sib_exif_opt.is_none();
        if sib_uses_sidecar_orientation && sib_exif_opt.unwrap_or(1) != src_exif {
            return Some(entry.file_name().to_string_lossy().into_owned());
        }
    }
    None
}

/// Orientation of a file, from its EXIF tag (`exif`) and its XMP `tiff:Orientation` (`xmp`):
/// - `stored`: the value a rotation starts from and writes back (for a RAW, relative to its sensor data, like other software);
/// - `view_fix`: what the interface must still apply on top of the webview, which turns an image it shows by its own EXIF tag only.
///   1 for the formats shown through a generated preview (RAW, HEIC, videos), whose orientation is applied by the backend.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Resolved {
    pub stored: u32,
    pub view_fix: u32,
}

/// Orientation of a file: in a JPEG, the EXIF tag wins over XMP unless `prefer_xmp` is true (sidecar-only mode with an existing sidecar);
/// in sidecar formats, the sidecar's XMP wins over the file's EXIF.
pub(crate) fn resolve_with(kind: Kind, exif: Option<u32>, xmp: Option<u32>, prefer_xmp: bool) -> Resolved {
    let exif = exif.filter(|value| (1..=8).contains(value));
    let xmp = xmp.filter(|value| (1..=8).contains(value));
    let stored = match kind {
        Kind::Fixed => return Resolved { stored: 1, view_fix: 1 },
        Kind::Jpeg if !prefer_xmp => exif.or(xmp),
        _ => xmp.or(exif),
    }
    .unwrap_or(1);
    let view_fix = if kind == Kind::Raw { 1 } else { compose(inverse(exif.unwrap_or(1)), stored) };
    Resolved { stored, view_fix }
}

#[cfg(test)]
pub(crate) fn resolve(kind: Kind, exif: Option<u32>, xmp: Option<u32>) -> Resolved {
    resolve_with(kind, exif, xmp, false)
}

/// Orientation to apply to the JPEG preview of a RAW: `preview` is the one found without the sidecar (see `thumbnails::raw_orientation`),
/// `container` the EXIF tag of the RAW. A sidecar value replaces the container one, the preview turning by the difference.
pub(crate) fn raw_preview_orientation(preview: u32, container: u32, sidecar: Option<u32>) -> u32 {
    match sidecar.filter(|value| (1..=8).contains(value)) {
        Some(value) if value != container => compose(compose(preview, inverse(container)), value),
        _ => preview,
    }
}

/// Orientation read in the files (EXIF of the file, XMP of the file or of its sidecar).
pub(crate) fn read(path: &Path) -> Resolved {
    let kind = kind_of(path);
    if kind == Kind::Fixed { return Resolved { stored: 1, view_fix: 1 }; }
    let prefer_xmp = crate::exiftool::sidecar_only() && crate::exif::active_sidecar(path).is_some();
    resolve_with(kind, crate::thumbnails::exif_orientation(path), crate::exif::read_xmp_orientation(path), prefer_xmp)
}

/// Writes `orientation` via `ExifTool` (see the module comment). Refused for HEIC / HEIF and videos.
#[cfg(test)]
pub(crate) fn write(path: &Path, orientation: u32) -> std::io::Result<()> {
    if !is_rotatable(path) {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "Rotation not supported for this format"));
    }
    if !(1..=8).contains(&orientation) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid orientation"));
    }
    crate::exiftool::write_orientation(path, orientation)
}

/// Writes `orientation` while the caller already holds `exiftool::path_lock(path)`.
pub(crate) fn write_locked(
    path: &Path,
    guard: &std::sync::MutexGuard<'static, ()>,
    orientation: u32,
) -> std::io::Result<()> {
    if !is_rotatable(path) {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "Rotation not supported for this format"));
    }
    if !(1..=8).contains(&orientation) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid orientation"));
    }
    crate::exiftool::write_orientation_locked(path, guard, orientation)
}

#[cfg(test)]
#[path = "tests/orientation.rs"]
mod tests;
