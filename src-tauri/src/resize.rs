//! Redimensionnement par lot des photos (commande `resize_photo`).
//!
//! Crates en Rust pur déjà utilisées par l'application : `jpeg-decoder` / `jpeg-encoder` (JPEG) et `png` (PNG, déjà présente
//! dans l'arbre de dépendances via Tauri). Aucune bibliothèque native à distribuer.
//!
//! Algorithme : moyenne par aires (`thumbnails::resize_area`), le filtre idéal pour une réduction : rapide (séparable, deux passes),
//! sans halo ni moiré. Les JPEG sont de plus décodés à échelle réduite (DCT 1/2, 1/4, 1/8) quand la cible est nettement plus petite
//! que l'original, ce qui évite de décoder une photo de 24 Mpx en pleine résolution. L'image n'est jamais agrandie.
//! Sources gérées : JPEG, PNG, RAW (aperçu JPEG intégré, comme pour les miniatures) et HEIC / HEIF (décodage heic-rs).

use std::borrow::Cow;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use jpeg_decoder::{Decoder, PixelFormat};
use jpeg_encoder::{ColorType, Encoder};
use serde::{Deserialize, Serialize};

use crate::thumbnails;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
/// Sérialise la résolution des conflits de noms et le renommage final : deux fichiers traités en parallèle ne peuvent pas viser le même nom.
static COMMIT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResizeMode {
    /// `value` = taille maximale du plus grand côté, en pixels.
    MaxSide,
    /// `value` = pourcentage (1 à 100) de chaque dimension.
    Percent,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputFormat {
    Jpeg,
    Png,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum PngCompression {
    Fast,
    Balanced,
    Best,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Ne rien écrire et signaler le conflit à l'interface.
    Ask,
    Replace,
    Increment,
    Skip,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResizeOptions {
    pub mode: ResizeMode,
    pub value: u32,
    pub format: OutputFormat,
    pub jpeg_quality: u8,
    pub png_compression: PngCompression,
    pub keep_metadata: bool,
    /// When true, source marks (rating, colour, flags) are stripped from copied metadata;
    /// defaults to false (marks kept) when omitted.
    #[serde(default)]
    pub clear_marks: bool,
    /// When true, copy and patch the source's active XMP sidecar (if any) alongside the resized file.
    #[serde(default)]
    pub copy_sidecar: bool,
    /// Dossier de destination ; absent ou vide = dossier de la photo source.
    pub destination: Option<String>,
    /// Recreate the source folder hierarchy below the chosen destination.
    #[serde(default)]
    pub preserve_folder_structure: bool,
    /// Tracked root containing this source photo, when folder hierarchy preservation is enabled.
    pub source_root: Option<String>,
    pub suffix: String,
    pub conflict: ConflictPolicy,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResizeOutcome {
    Done { output: String, width: u32, height: u32 },
    /// Le fichier de destination existe et la politique était « Ask » : rien n'a été écrit.
    Conflict { output: String },
    Skipped { output: String },
}

/// Image décodée : RGB 8 bits (+ canal alpha éventuel), dans l'orientation stockée dans le fichier.
struct Raster {
    rgb: Vec<u8>,
    alpha: Option<Vec<u8>>,
    width: usize,
    height: usize,
}

/// Ce qui est repris du JPEG source quand il est converti en JPEG.
#[derive(Default)]
struct SourceMetadata {
    exif: Option<Vec<u8>>,
    xmp: Option<Vec<u8>>,
    iptc: Option<Vec<u8>>,
    icc: Option<Vec<u8>>,
}

pub fn resize_photo(source: &Path, options: &ResizeOptions) -> Result<ResizeOutcome, String> {
    validate_options(options)?;
    if !source.is_file() { return Err(format!("Fichier introuvable : {}", source.display())); }
    let target = target_path(source, options)?;
    if is_same_file(&target, source) {
        return Err("Le fichier de destination est la photo d'origine : choisissez un autre dossier ou un suffixe".into());
    }

    // Conflit détecté avant tout calcul : « Passer » ou la question à l'utilisateur ne coûtent pas un encodage.
    match resolve_conflict(&target, options.conflict) {
        Resolution::Write(_) => {}
        Resolution::Ask => return Ok(ResizeOutcome::Conflict { output: path_text(&target) }),
        Resolution::Skip => return Ok(ResizeOutcome::Skipped { output: path_text(&target) }),
    }

    let (bytes, width, height, pixel_orientation) = render(source, options)?;

    let directory = target.parent().ok_or("Dossier de destination invalide")?;
    fs::create_dir_all(directory).map_err(|error| format!("Création du dossier de destination impossible : {error}"))?;
    let temp = directory.join(format!(".photoboggan-resize-{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
    // Flushed to the disk before the rename: with "Replace", the rename takes the place of an existing file, which must never become an
    // empty or partial file after a power cut.
    if let Err(error) = fs::write(&temp, &bytes).and_then(|()| crate::flush_to_disk(&temp)) {
        let _ = fs::remove_file(&temp); // écriture partielle (disque plein…) : rien ne reste dans le dossier de l'utilisateur
        return Err(format!("Écriture impossible : {error}"));
    }

    // Le nom est résolu une seconde fois sous verrou : un autre fichier du lot a pu créer la même cible entre-temps.
    // Le verrou ne protège aucune donnée : un verrou « empoisonné » par une panique ailleurs reste utilisable.
    let _guard = COMMIT_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let final_path = match resolve_conflict(&target, options.conflict) {
        Resolution::Write(path) => path,
        Resolution::Ask => { let _ = fs::remove_file(&temp); return Ok(ResizeOutcome::Conflict { output: path_text(&target) }); }
        Resolution::Skip => { let _ = fs::remove_file(&temp); return Ok(ResizeOutcome::Skipped { output: path_text(&target) }); }
    };
    if final_path.is_dir() {
        let _ = fs::remove_file(&temp);
        return Err(format!("« {} » est un dossier", final_path.display()));
    }
    // "Replace": the existing file (possibly an original of the same name in the chosen folder) goes to the trash, where it can be restored,
    // instead of being overwritten for good. No trash on that drive (network share, some removable media): nothing is replaced.
    // Acquire `path_lock(&final_path)` (never locking `source` at the same time) so an in-flight metadata write cannot collide with replacement.
    let _path_guard = crate::exiftool::path_lock(&final_path);
    if final_path.exists() {
        crate::replace_file_via_trash(&temp, &final_path)?;
    } else if let Err(error) = fs::rename(&temp, &final_path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("Écriture impossible : {error}"));
    }
    crate::sync_parent_dir(&final_path);
    if options.copy_sidecar {
        copy_patched_sidecar(source, &final_path, options, pixel_orientation, width, height)?;
    }
    Ok(ResizeOutcome::Done { output: path_text(&final_path), width: width as u32, height: height as u32 })
}

fn copy_patched_sidecar(
    source: &Path,
    final_path: &Path,
    options: &ResizeOptions,
    pixel_orientation: u32,
    width: usize,
    height: usize,
) -> Result<(), String> {
    copy_patched_sidecar_with_naming(
        source,
        final_path,
        options,
        pixel_orientation,
        width,
        height,
        crate::exiftool::compatible_sidecar_naming(),
    )
}

fn copy_patched_sidecar_with_naming(
    source: &Path,
    final_path: &Path,
    options: &ResizeOptions,
    pixel_orientation: u32,
    width: usize,
    height: usize,
    compatible_naming: bool,
) -> Result<(), String> {
    let Some(src_sidecar) = crate::exif::active_sidecar(source) else { return Ok(()); };
    let raw_bytes = fs::read(&src_sidecar).map_err(|e| format!("Lecture du sidecar XMP impossible : {e}"))?;
    let text = match String::from_utf8(raw_bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().into_iter().map(char::from).collect(),
    };
    let patched = patch_xmp_orientation(text.as_bytes());
    let mut xmp_text = String::from_utf8_lossy(&patched).into_owned();
    if pixel_orientation > 1 {
        xmp_text = crate::exif::rotate_xmp_regions(&xmp_text, pixel_orientation, width as i64, height as i64);
    }
    if options.clear_marks {
        xmp_text = crate::exif::strip_xmp_marks(&xmp_text);
    }
    let dst_sidecar = if compatible_naming
        && crate::exif::has_same_stem_sibling(final_path) == Some(false)
    {
        final_path.with_extension("xmp")
    } else {
        crate::exif::append_os_suffix(final_path, ".xmp")
    };
    if dst_sidecar.exists() && options.conflict != ConflictPolicy::Replace {
        return Ok(());
    }
    let parent = dst_sidecar.parent().ok_or("Dossier de destination invalide")?;
    let temp_xmp = parent.join(format!(
        ".photoboggan-resize-{}-{}.tmp.xmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temp_xmp, xmp_text.as_bytes()).and_then(|()| crate::flush_to_disk(&temp_xmp)) {
        let _ = fs::remove_file(&temp_xmp);
        return Err(format!("Écriture du sidecar XMP impossible : {error}"));
    }
    if dst_sidecar.exists() {
        crate::replace_file_via_trash(&temp_xmp, &dst_sidecar)?;
    } else if let Err(error) = fs::rename(&temp_xmp, &dst_sidecar) {
        let _ = fs::remove_file(&temp_xmp);
        return Err(format!("Écriture du sidecar XMP impossible : {error}"));
    }
    crate::sync_parent_dir(&dst_sidecar);
    Ok(())
}

fn validate_options(options: &ResizeOptions) -> Result<(), String> {
    match options.mode {
        ResizeMode::MaxSide if !(1..=100_000).contains(&options.value) => return Err("Taille maximale invalide".into()),
        ResizeMode::Percent if !(1..=100).contains(&options.value) => return Err("Pourcentage invalide (1 à 100)".into()),
        _ => {}
    }
    if options.suffix.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c)) {
        return Err("Le suffixe contient un caractère interdit dans un nom de fichier".into());
    }
    Ok(())
}

fn path_text(path: &Path) -> String { path.to_string_lossy().into_owned() }

/// Chemin de sortie : dossier choisi (ou dossier source) + nom d'origine sans extension + suffixe + extension du format.
fn target_path(source: &Path, options: &ResizeOptions) -> Result<PathBuf, String> {
    let destination = options.destination.as_deref().map(str::trim).filter(|value| !value.is_empty());
    let mut directory = match destination {
        Some(destination) => {
            let directory = PathBuf::from(destination);
            if !directory.is_dir() { return Err(format!("Dossier de destination introuvable : {destination}")); }
            directory
        }
        None => source.parent().ok_or("Dossier source invalide")?.to_path_buf(),
    };
    if options.preserve_folder_structure && destination.is_some() {
        let root = options.source_root.as_deref().map(str::trim).filter(|value| !value.is_empty())
            .ok_or("Dossier racine source introuvable : impossible de préserver l'arborescence")?;
        let relative = source.strip_prefix(Path::new(root))
            .map_err(|_| "La photo n'appartient pas au dossier racine suivi indiqué".to_string())?;
        let relative_parent = relative.parent().ok_or("Chemin relatif de la photo invalide")?;
        directory.push(relative_parent);
    }
    let stem = source.file_stem().map(|value| value.to_string_lossy().into_owned()).ok_or("Nom de fichier invalide")?;
    let extension = match options.format { OutputFormat::Jpeg => "jpg", OutputFormat::Png => "png" };
    Ok(directory.join(format!("{stem}{}.{extension}", options.suffix)))
}

/// Les deux chemins désignent-ils le même fichier ? Fichiers existants : comparaison des chemins canoniques. Cible pas encore créée : même dossier
/// (canonique) et même nom ; la casse n'est ignorée que sous Windows (sous Linux, « photo.JPG » et « photo.jpg » sont deux fichiers).
fn is_same_file(first: &Path, second: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(first), fs::canonicalize(second)) { return a == b; }
    let split = |path: &Path| (
        path.parent().and_then(|parent| fs::canonicalize(parent).ok()),
        path.file_name().map(|name| name.to_string_lossy().into_owned()),
    );
    let ((directory_a, name_a), (directory_b, name_b)) = (split(first), split(second));
    let same_name = if cfg!(windows) { name_a.map(|name| name.to_lowercase()) == name_b.map(|name| name.to_lowercase()) } else { name_a == name_b };
    directory_a.is_some() && directory_a == directory_b && same_name
}

enum Resolution {
    Write(PathBuf),
    Ask,
    Skip,
}

/// « `photo_s.jpg` » existe : « `photo_s_1.jpg` », « `photo_s_2.jpg` »… (premier nom libre).
fn incremented_name(target: &Path) -> PathBuf {
    let directory = target.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = target.file_stem().map(|value| value.to_string_lossy().into_owned()).unwrap_or_default();
    let extension = target.extension().map(|value| format!(".{}", value.to_string_lossy())).unwrap_or_default();
    let mut index = 1u32;
    loop {
        let candidate = directory.join(format!("{stem}_{index}{extension}"));
        if !candidate.exists() { return candidate; }
        index += 1;
    }
}

fn resolve_conflict(target: &Path, policy: ConflictPolicy) -> Resolution {
    if !target.exists() { return Resolution::Write(target.to_path_buf()); }
    match policy {
        ConflictPolicy::Ask => Resolution::Ask,
        ConflictPolicy::Skip => Resolution::Skip,
        ConflictPolicy::Replace => Resolution::Write(target.to_path_buf()),
        ConflictPolicy::Increment => Resolution::Write(incremented_name(target)),
    }
}

// ---------------------------------------------------------------------------
// Décodage, redimensionnement, encodage
// ---------------------------------------------------------------------------

fn is_raw_extension(extension: &str) -> bool {
    thumbnails::is_raw_extension(extension)
}

/// Dimensions finales pour des dimensions sources données (jamais plus grandes que la source).
fn target_size(options: &ResizeOptions, width: usize, height: usize) -> (usize, usize) {
    let scale = match options.mode {
        ResizeMode::Percent => f64::from(options.value.min(100)) / 100.0,
        ResizeMode::MaxSide => {
            let longest = width.max(height) as f64;
            (f64::from(options.value) / longest).min(1.0)
        }
    };
    if scale >= 1.0 { return (width, height); }
    (((width as f64 * scale).round() as usize).max(1), ((height as f64 * scale).round() as usize).max(1))
}

/// Renvoie les octets du fichier de sortie, ses dimensions et la rotation appliquée aux pixels.
fn render(source: &Path, options: &ResizeOptions) -> Result<(Vec<u8>, usize, usize, u32), String> {
    let extension = source.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
    let data = fs::read(source).map_err(|error| format!("Lecture impossible : {error}"))?;

    let is_png = data.starts_with(&[0x89, b'P', b'N', b'G']);
    let is_jpeg = data.starts_with(&[0xff, 0xd8]);
    // `original` : dimensions du fichier source (un JPEG peut être décodé à échelle réduite, la cible se calcule sur l'original).
    // `orientation` : rotation à appliquer aux pixels ; `exif_orientation` : valeur à remettre à 1 dans l'EXIF recopié (différente pour le HEIC,
    // dont le décodeur a déjà appliqué la rotation du conteneur alors que l'EXIF garde l'orientation d'origine).
    let (raster, original, metadata, orientation, exif_orientation) = if is_png {
        let (raster, icc) = decode_png(&data)?;
        let original = (raster.width, raster.height);
        (raster, original, SourceMetadata { icc, ..SourceMetadata::default() }, 1, 1)
    } else if crate::heif::is_heif_path(source) {
        let decoded = crate::heif::decode(source)?;
        let original = (decoded.width, decoded.height);
        let xmp = crate::heif::read_xmp(source).map(|packet| [XMP_HEADER, packet.as_bytes()].concat());
        let metadata = SourceMetadata { exif: crate::heif::exif_app1_payload(source), xmp, iptc: None, icc: decoded.icc };
        (Raster { rgb: decoded.rgb, alpha: None, width: decoded.width, height: decoded.height }, original, metadata, 1, thumbnails::read_orientation(source))
    } else if is_jpeg || is_raw_extension(&extension) {
        let jpeg = if is_jpeg { Cow::Borrowed(data.as_slice()) } else { Cow::Owned(thumbnails::extract_raw_preview(source)?) };
        let (raster, original) = decode_jpeg(&jpeg, options)?;
        let orientation = thumbnails::read_orientation(source);
        (raster, original, read_jpeg_metadata(&jpeg), orientation, orientation)
    } else {
        return Err("Format source non pris en charge pour le redimensionnement (JPEG, PNG, RAW et HEIC / HEIF uniquement)".into());
    };

    // Réduction (dans l'orientation stockée), puis orientation EXIF appliquée aux pixels : la photo s'affiche correctement
    // même sans tag d'orientation dans le fichier de sortie.
    let (target_width, target_height) = target_size(options, original.0, original.1);
    let raster = resize_raster(raster, target_width, target_height);
    let raster = orient_raster(raster, orientation);
    let (width, height) = (raster.width, raster.height);

    let bytes = match options.format {
        OutputFormat::Jpeg => encode_jpeg(&raster, options, &metadata, exif_orientation, orientation)?,
        OutputFormat::Png => encode_png(&raster, options, metadata.icc.as_deref())?,
    };
    Ok((bytes, width, height, orientation))
}

fn decode_jpeg(bytes: &[u8], options: &ResizeOptions) -> Result<(Raster, (usize, usize)), String> {
    let mut decoder = Decoder::new(Cursor::new(bytes));
    decoder.read_info().map_err(|error| format!("JPEG illisible : {error}"))?;
    let info = decoder.info().ok_or("En-tête JPEG absent")?;
    thumbnails::check_pixel_count(u32::from(info.width), u32::from(info.height))?;
    let (source_width, source_height) = (info.width as usize, info.height as usize);
    let (target_width, target_height) = target_size(options, source_width, source_height);
    if target_width < source_width {
        // Décodage à échelle réduite : au moins 1,5 fois la cible, la moyenne par aires fait le reste.
        let request = |value: usize| (value * 3 / 2).clamp(1, u16::MAX as usize) as u16;
        decoder.scale(request(target_width), request(target_height)).map_err(|error| format!("Réduction JPEG impossible : {error}"))?;
    }
    let pixels = decoder.decode().map_err(|error| format!("Décodage JPEG impossible : {error}"))?;
    let info = decoder.info().ok_or("En-tête JPEG absent")?;
    let (width, height) = (info.width as usize, info.height as usize);
    let rgb = match info.pixel_format {
        PixelFormat::RGB24 => pixels,
        PixelFormat::L8 => pixels.iter().flat_map(|&value| [value, value, value]).collect(),
        PixelFormat::L16 | PixelFormat::CMYK32 => return Err("JPEG CMYK ou 16 bits non pris en charge".into()),
    };
    if width == 0 || height == 0 || rgb.len() != width * height * 3 { return Err("Dimensions JPEG incohérentes".into()); }
    Ok((Raster { rgb, alpha: None, width, height }, (source_width, source_height)))
}

fn decode_png(bytes: &[u8]) -> Result<(Raster, Option<Vec<u8>>), String> {
    let png = thumbnails::decode_png(Cursor::new(bytes), true, false)?;
    Ok((Raster { rgb: png.rgb, alpha: png.alpha, width: png.width, height: png.height }, png.icc))
}

fn resize_raster(raster: Raster, width: usize, height: usize) -> Raster {
    if raster.width == width && raster.height == height { return raster; }
    let Raster { mut rgb, alpha, width: source_width, height: source_height } = raster;
    let Some(alpha) = alpha else {
        return Raster { rgb: thumbnails::resize_area(&rgb, source_width, source_height, width, height), alpha: None, width, height };
    };
    // Avec transparence : moyenne sur des couleurs prémultipliées, sinon les pixels transparents (souvent noirs) assombrissent les bords.
    for (pixel, &a) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(&alpha) {
        for channel in pixel { *channel = ((u32::from(*channel) * u32::from(a) + 127) / 255) as u8; }
    }
    let mut rgb = thumbnails::resize_area(&rgb, source_width, source_height, width, height);
    let alpha_as_rgb: Vec<u8> = alpha.iter().flat_map(|&a| [a, a, a]).collect();
    let alpha: Vec<u8> = thumbnails::resize_area(&alpha_as_rgb, source_width, source_height, width, height).as_chunks::<3>().0.iter().map(|pixel| pixel[0]).collect();
    for (pixel, &a) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(&alpha) {
        if a == 0 || a == 255 { continue; }
        for channel in pixel { *channel = ((u32::from(*channel) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8; }
    }
    Raster { rgb, alpha: Some(alpha), width, height }
}

fn orient_raster(raster: Raster, orientation: u32) -> Raster {
    if orientation <= 1 { return raster; }
    let Raster { rgb, alpha, width, height } = raster;
    let (rgb, new_width, new_height) = thumbnails::apply_orientation(rgb, width, height, orientation);
    let alpha = alpha.map(|alpha| {
        let as_rgb: Vec<u8> = alpha.iter().flat_map(|&a| [a, a, a]).collect();
        thumbnails::apply_orientation(as_rgb, width, height, orientation).0.as_chunks::<3>().0.iter().map(|pixel| pixel[0]).collect()
    });
    Raster { rgb, alpha, width: new_width, height: new_height }
}

// `pixel_orientation` : rotation appliquée aux pixels (les zones de visage du XMP la suivent, voir patch_xmp).
fn encode_jpeg(raster: &Raster, options: &ResizeOptions, metadata: &SourceMetadata, orientation: u32, pixel_orientation: u32) -> Result<Vec<u8>, String> {
    if raster.width > u16::MAX as usize || raster.height > u16::MAX as usize { return Err("Image trop grande pour le JPEG".into()); }
    // Le JPEG n'a pas de transparence : aplatie sur fond blanc.
    let flattened;
    let rgb: &[u8] = match &raster.alpha {
        Some(alpha) => {
            flattened = raster.rgb.as_chunks::<3>().0.iter().zip(alpha).flat_map(|(pixel, &a)| {
                pixel.iter().map(move |&c| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8)
            }).collect::<Vec<u8>>();
            &flattened
        }
        None => &raster.rgb,
    };
    let mut output = Vec::new();
    let mut encoder = Encoder::new(&mut output, options.jpeg_quality.clamp(1, 100));
    // Le profil de couleur est toujours conservé (sans lui, les couleurs changent à l'affichage) ; EXIF, XMP et IPTC seulement si demandé.
    // Un segment refusé par l'encodeur (trop gros pour un segment JPEG) est une erreur : jamais un fichier écrit sans son profil ou ses métadonnées.
    if let Some(icc) = &metadata.icc {
        encoder.add_icc_profile(icc).map_err(|error| format!("Profil de couleur impossible à intégrer au JPEG : {error}"))?;
    }
    if options.keep_metadata {
        let refused = |what: &str, error: jpeg_encoder::EncodingError| {
            format!("{what} impossible à intégrer au JPEG ({error}) : désactivez la conservation des métadonnées pour redimensionner cette photo")
        };
        if let Some(exif) = &metadata.exif {
            let mut exif = exif.clone();
            patch_exif(&mut exif, raster.width as u32, raster.height as u32, orientation);
            if options.clear_marks { clear_exif_rating(&mut exif); }
            encoder.add_app_segment(1, &exif).map_err(|error| refused("EXIF", error))?;
        }
        if let Some(xmp) = &metadata.xmp {
            let mut xmp = patch_xmp(xmp, pixel_orientation, raster.width, raster.height);
            if options.clear_marks { xmp = clear_xmp_marks(&xmp); }
            encoder.add_app_segment(1, &xmp).map_err(|error| refused("XMP", error))?;
        }
        if let Some(iptc) = &metadata.iptc { encoder.add_app_segment(13, iptc).map_err(|error| refused("IPTC", error))?; }
    }
    encoder.encode(rgb, raster.width as u16, raster.height as u16, ColorType::Rgb).map_err(|error| format!("Encodage JPEG impossible : {error}"))?;
    Ok(output)
}

fn encode_png(raster: &Raster, options: &ResizeOptions, icc: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut info = png::Info::with_size(raster.width as u32, raster.height as u32);
    info.color_type = if raster.alpha.is_some() { png::ColorType::Rgba } else { png::ColorType::Rgb };
    info.bit_depth = png::BitDepth::Eight;
    info.icc_profile = icc.map(Cow::Borrowed);
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::with_info(&mut output, info).map_err(|error| format!("Encodage PNG impossible : {error}"))?;
        encoder.set_compression(match options.png_compression {
            PngCompression::Fast => png::Compression::Fast,
            PngCompression::Balanced => png::Compression::Balanced,
            PngCompression::Best => png::Compression::High,
        });
        let mut writer = encoder.write_header().map_err(|error| format!("Encodage PNG impossible : {error}"))?;
        match &raster.alpha {
            Some(alpha) => {
                let mut interleaved = Vec::with_capacity(raster.rgb.len() / 3 * 4);
                for (pixel, &a) in raster.rgb.as_chunks::<3>().0.iter().zip(alpha) { interleaved.extend_from_slice(pixel); interleaved.push(a); }
                writer.write_image_data(&interleaved)
            }
            None => writer.write_image_data(&raster.rgb),
        }.map_err(|error| format!("Encodage PNG impossible : {error}"))?;
    }
    Ok(output)
}

// ---------------------------------------------------------------------------
// Métadonnées JPEG : lecture des segments APPn de la source et mise à jour pour l'image redimensionnée
// ---------------------------------------------------------------------------

const EXIF_HEADER: &[u8] = b"Exif\0\0";
const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ICC_HEADER: &[u8] = b"ICC_PROFILE\0";
const PHOTOSHOP_HEADER: &[u8] = b"Photoshop 3.0\0";

/// Parcourt les segments de l'en-tête (jusqu'au début des données image) : EXIF, XMP, IPTC et profil ICC (reconstitué s'il est en plusieurs morceaux).
fn read_jpeg_metadata(data: &[u8]) -> SourceMetadata {
    let mut metadata = SourceMetadata::default();
    let mut icc_chunks: Vec<(u8, Vec<u8>)> = Vec::new();
    for segment in crate::exif::jpeg_segments(data) {
        let (marker, payload) = (segment.marker, segment.content(data));
        match marker {
            0xe1 if payload.starts_with(EXIF_HEADER) && metadata.exif.is_none() => metadata.exif = Some(payload.to_vec()),
            0xe1 if payload.starts_with(XMP_HEADER) && metadata.xmp.is_none() => metadata.xmp = Some(payload.to_vec()),
            0xed if payload.starts_with(PHOTOSHOP_HEADER) && metadata.iptc.is_none() => metadata.iptc = Some(payload.to_vec()),
            0xe2 if payload.starts_with(ICC_HEADER) && payload.len() > ICC_HEADER.len() + 2 => {
                icc_chunks.push((payload[ICC_HEADER.len()], payload[ICC_HEADER.len() + 2..].to_vec()));
            }
            _ => {}
        }
    }
    if !icc_chunks.is_empty() {
        icc_chunks.sort_by_key(|(sequence, _)| *sequence);
        metadata.icc = Some(icc_chunks.into_iter().flat_map(|(_, chunk)| chunk).collect());
    }
    metadata
}

fn read_u16(bytes: &[u8], at: usize, little: bool) -> Option<u16> {
    let pair = [*bytes.get(at)?, *bytes.get(at + 1)?];
    Some(if little { u16::from_le_bytes(pair) } else { u16::from_be_bytes(pair) })
}

fn read_u32(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    let quad = [*bytes.get(at)?, *bytes.get(at + 1)?, *bytes.get(at + 2)?, *bytes.get(at + 3)?];
    Some(if little { u32::from_le_bytes(quad) } else { u32::from_be_bytes(quad) })
}

fn write_u16(bytes: &mut [u8], at: usize, value: u16, little: bool) {
    if let Some(target) = bytes.get_mut(at..at + 2) { target.copy_from_slice(&if little { value.to_le_bytes() } else { value.to_be_bytes() }); }
}

fn write_u32(bytes: &mut [u8], at: usize, value: u32, little: bool) {
    if let Some(target) = bytes.get_mut(at..at + 4) { target.copy_from_slice(&if little { value.to_le_bytes() } else { value.to_be_bytes() }); }
}

/// Adapts copied EXIF to the resized image in place (structure and other tags stay untouched):
/// resets Orientation to 1 if pixels were rotated, updates `PixelXDimension` / `PixelYDimension`,
/// and clears the IFD1 thumbnail pointer since it would no longer match the image.
fn patch_exif(segment: &mut [u8], width: u32, height: u32, original_orientation: u32) {
    let tiff = EXIF_HEADER.len();
    let little = match segment.get(tiff..tiff + 2) { Some(b"II") => true, Some(b"MM") => false, _ => return };
    if read_u16(segment, tiff + 2, little) != Some(42) { return; }
    let Some(ifd0) = read_u32(segment, tiff + 4, little).and_then(|offset| tiff.checked_add(offset as usize)) else { return };
    let Some(count) = read_u16(segment, ifd0, little) else { return };
    let mut exif_ifd = None;
    for index in 0..count as usize {
        let Some(entry) = index.checked_mul(12).and_then(|offset| ifd0.checked_add(2)?.checked_add(offset)) else { break };
        match read_u16(segment, entry, little) {
            Some(0x0112) if original_orientation > 1 => {
                if let Some(val_at) = entry.checked_add(8) { write_u16(segment, val_at, 1, little); }
            }
            Some(0x8769) => exif_ifd = entry.checked_add(8).and_then(|val_at| read_u32(segment, val_at, little)),
            _ => {}
        }
    }
    if let Some(next_ifd) = (count as usize).checked_mul(12).and_then(|offset| ifd0.checked_add(2)?.checked_add(offset)) {
        write_u32(segment, next_ifd, 0, little);
    }
    let Some(exif_ifd) = exif_ifd.and_then(|offset| tiff.checked_add(offset as usize)) else { return };
    let Some(count) = read_u16(segment, exif_ifd, little) else { return };
    for index in 0..count as usize {
        let Some(entry) = index.checked_mul(12).and_then(|offset| exif_ifd.checked_add(2)?.checked_add(offset)) else { break };
        let value = match read_u16(segment, entry, little) { Some(0xa002) => width, Some(0xa003) => height, _ => continue };
        let (Some(type_at), Some(val_at)) = (entry.checked_add(2), entry.checked_add(8)) else { break };
        match read_u16(segment, type_at, little) {
            Some(3) => write_u16(segment, val_at, value.min(u32::from(u16::MAX)) as u16, little),
            Some(4) => write_u32(segment, val_at, value, little),
            _ => {}
        }
    }
}

/// Resets Windows EXIF ratings (Rating 0x4746, `RatingPercent` 0x4749, IFD0) to 0 in place without altering segment layout.
fn clear_exif_rating(segment: &mut [u8]) {
    let tiff = EXIF_HEADER.len();
    let little = match segment.get(tiff..tiff + 2) { Some(b"II") => true, Some(b"MM") => false, _ => return };
    let Some(ifd0) = read_u32(segment, tiff + 4, little).and_then(|offset| tiff.checked_add(offset as usize)) else { return };
    let Some(count) = read_u16(segment, ifd0, little) else { return };
    for index in 0..count as usize {
        let Some(entry) = index.checked_mul(12).and_then(|offset| ifd0.checked_add(2)?.checked_add(offset)) else { break };
        let (Some(type_at), Some(val_at)) = (entry.checked_add(2), entry.checked_add(8)) else { break };
        if matches!(read_u16(segment, entry, little), Some(0x4746 | 0x4749)) && read_u16(segment, type_at, little) == Some(3) {
            write_u16(segment, val_at, 0, little);
        }
    }
}

/// Retire du paquet XMP (précédé de son en-tête `http://ns.adobe.com/xap/1.0/\0`) les marquages : note, couleur, fanions.
fn clear_xmp_marks(segment: &[u8]) -> Vec<u8> {
    let Some(packet) = segment.strip_prefix(XMP_HEADER) else { return segment.to_vec() };
    let Ok(text) = std::str::from_utf8(packet) else { return segment.to_vec() };
    [XMP_HEADER, crate::exif::strip_xmp_marks(text).as_bytes()].concat()
}

/// XMP recopié : orientation remise à 1 et, si les pixels ont été tournés, zones de visage (MWG, Microsoft) tournées de la même façon, avec les
/// dimensions de sortie. Sans rotation, les coordonnées normalisées restent justes : seul l'orientation change.
fn patch_xmp(segment: &[u8], pixel_orientation: u32, width: usize, height: usize) -> Vec<u8> {
    let patched = patch_xmp_orientation(segment);
    if pixel_orientation <= 1 { return patched; }
    let Some(packet) = patched.strip_prefix(XMP_HEADER) else { return patched; };
    let Ok(text) = std::str::from_utf8(packet) else { return patched; };
    let rotated = crate::exif::rotate_xmp_regions(text, pixel_orientation, width as i64, height as i64);
    [XMP_HEADER, rotated.as_bytes()].concat()
}

/// Resets `tiff:Orientation` in an XMP packet to 1 (pixels are already rotated) without panicking on truncated or multi-byte UTF-8 input.
fn patch_xmp_orientation(segment: &[u8]) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(segment) else { return segment.to_vec() };
    let mut updated = text.to_string();
    // Attribute form: tiff:Orientation="6" or tiff:Orientation='6'
    if let Some(start) = updated.find("tiff:Orientation=") {
        let quote_at = start + "tiff:Orientation=".len();
        if let Some(quote) = updated.get(quote_at..).and_then(|rest| rest.chars().next()).filter(|&c| c == '"' || c == '\'') {
            let value_start = quote_at + 1;
            if let Some(end) = updated.get(value_start..).and_then(|rest| rest.find(quote)) {
                updated.replace_range(value_start..value_start + end, "1");
            }
        }
    }
    // Element form: <tiff:Orientation>6</tiff:Orientation>
    if let Some(start) = updated.find("<tiff:Orientation>") {
        let value_start = start + "<tiff:Orientation>".len();
        if let Some(end) = updated.get(value_start..).and_then(|rest| rest.find('<')) {
            updated.replace_range(value_start..value_start + end, "1");
        }
    }
    updated.into_bytes()
}

#[cfg(test)]
#[path = "tests/resize.rs"]
mod tests;
