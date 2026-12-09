use std::fs;
use std::path::Path;
use std::io::{BufReader, Read};
use exif::{Context, In, Tag, Value};

#[derive(Default)]
pub struct ExifMetadata {
    pub date_taken: String,
    /// Resolved UTC offset (`"+HH:MM"` / `"-HH:MM"`) matching `date_taken`, if present.
    pub date_offset: Option<String>,
    /// Date and optional UTC offset from each source, in `DATE_SOURCE_IDS` order.
    pub date_sources: [Option<(String, Option<String>)>; 6],
    pub aperture: String,
    pub shutter_speed: String,
    pub iso: i32,
    pub focal_length: String,
    pub manufacturer: String,
    pub camera_model: String,
    pub lens_model: String,
    /// Camera manufacturer from each source, in `CAMERA_SOURCE_IDS` order (`xmp-tiff`, `exif`).
    pub camera_make_sources: [Option<String>; 2],
    /// Camera model from each source, in `CAMERA_SOURCE_IDS` order (`xmp-tiff`, `exif`).
    pub camera_model_sources: [Option<String>; 2],
    /// Lens model from each source, in `LENS_SOURCE_IDS` order (`xmp-exifex`, `xmp-aux`, `exif`).
    pub lens_sources: [Option<String>; 3],
    /// Focal length from each source, in `FOCAL_SOURCE_IDS` order (`xmp-exif`, `exif`).
    pub focal_sources: [Option<String>; 2],
    pub width: i32,
    pub height: i32,
    pub rating: i32,
    pub color_flag: String,
    pub keywords: String,
    // Mots-clés hiérarchiques actifs lus dans le fichier : un chemin par mot-clé (ex. ["Lieux", "France", "Paris"]), voir parse_hierarchical_keywords.
    pub keyword_paths: Vec<Vec<String>>,
    /// Titre retenu : la première source non vide dans l'ordre de priorité réglé (voir `TITLE_SOURCE_IDS`).
    pub title: String,
    /// Description retenue (colonne `caption` de la base) : la première source non vide dans l'ordre de priorité réglé (voir `DESCRIPTION_SOURCE_IDS`).
    pub caption: String,
    /// Valeur de chaque source de titre et de description, utile à la vérification après écriture.
    pub text_sources: TextSources,
    /// Note de chaque source (en étoiles, 0 à 5), dans l'ordre de `RATING_SOURCE_IDS`.
    pub rating_sources: [Option<i32>; 5],
    /// Couleur de chaque source (clé de couleur), dans l'ordre de `COLOR_SOURCE_IDS`.
    pub color_sources: [Option<&'static str>; 3],
    /// Fanion pick retenu (clé de `PICK_FLAGS`) : la première source présente dans l'ordre de priorité réglé (voir `PICK_SOURCE_IDS`).
    pub pick_flag: String,
    /// Fanion pick de chaque source, dans l'ordre de `PICK_SOURCE_IDS` (None : propriété absente ; « none » : valeur explicite « aucun fanion »).
    pub pick_sources: [Option<&'static str>; 3],
    /// Coordonnées GPS retenues (latitude, longitude en degrés décimaux) : la première source valide dans l'ordre de priorité réglé
    /// (voir `GPS_SOURCE_IDS`). Lues seulement : l'application ne les écrit jamais.
    pub gps: Option<(f64, f64)>,
    /// Coordonnées de chaque source, dans l'ordre de `GPS_SOURCE_IDS`.
    pub gps_sources: [Option<(f64, f64)>; 2],
    /// Flash déclenché (Some(true)), non déclenché (Some(false)) ou information absente (None) : tag EXIF Flash (bit 0), sinon XMP exif:Fired.
    pub flash: Option<bool>,
    /// Auteur, copyright, crédit, conditions d'utilisation et e-mail de l'auteur retenus : la première source non vide dans l'ordre de priorité réglé
    /// (voir `AUTHOR_SOURCE_IDS` et les listes voisines).
    pub rights: Rights,
    /// Valeur de chaque source de ces cinq champs, utile à la vérification après écriture.
    pub rights_sources: RightsSources,
    /// Structure XMP `Iptc4xmpCore:CreatorContactInfo` lue en entier (seul l'e-mail est modifiable dans l'interface ; les autres champs sont conservés à l'écriture).
    pub contact: ContactInfo,
    /// Orientation EXIF et zones de visage (voir faces.rs).
    pub faces: crate::faces::PhotoFaces,
}

fn xmp_value(xml: &str, names: &[&str]) -> Option<String> {
    for name in names {
        // XMP est du XML : attributs rdf et valeurs d'élément acceptés, avec n'importe quel préfixe d'espace de noms
        // (selon l'éditeur de métadonnées).
        let mut search_from = 0;
        while let Some(rel) = xml[search_from..].find(name) {
            let start = search_from + rel;
            let before_ok = start == 0 || !xml.as_bytes()[start - 1].is_ascii_alphanumeric();
            let after = start + name.len();
            let after_ok = xml.as_bytes().get(after).is_some_and(|b| *b == b'=' || *b == b'>' || b.is_ascii_whitespace());
            if before_ok && after_ok {
                let tail = &xml[after..];
                let tail = tail.trim_start();
                if let Some(tail) = tail.strip_prefix('=') {
                    let value = tail.trim_start();
                    if let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') {
                        let body = &value[quote.len_utf8()..];
                        if let Some(end) = body.find(quote) { return Some(body[..end].to_string()); }
                    }
                } else if let Some(open_end) = tail.find('>') {
                    let value = tail[open_end + 1..].trim_start();
                    if let Some(end) = value.find('<') { return Some(value[..end].trim().to_string()); }
                }
            }
            search_from = after;
            if search_from >= xml.len() { break; }
        }
    }
    None
}

const JPEG_XMP_HEADER: &[u8; 29] = b"http://ns.adobe.com/xap/1.0/\0";

/// Segment de l'en-tête d'un JPEG : position dans le fichier, marqueur et début du contenu (après les deux octets de longueur).
#[derive(Clone, Copy)]
pub(crate) struct JpegSegment {
    /// Segment start offset, including leading 0xFF fill bytes (used by tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub start: usize,
    /// Fin du segment (exclue).
    pub end: usize,
    pub marker: u8,
    /// Début du contenu ; le contenu s'étend jusqu'à `end`.
    pub payload: usize,
}

impl JpegSegment {
    pub fn content<'a>(&self, data: &'a [u8]) -> &'a [u8] { &data[self.payload..self.end] }
}

/// Segments de l'en-tête d'un JPEG, jusqu'au début des données image (SOS) ou à la fin du fichier (EOI). Les octets de remplissage 0xFF et
/// les marqueurs sans contenu (TEM, `RSTn`) sont sautés. Une structure illisible arrête le parcours et lève `malformed`.
pub(crate) struct JpegSegments<'a> {
    data: &'a [u8],
    pos: usize,
    pub malformed: bool,
}

pub(crate) fn jpeg_segments(data: &[u8]) -> JpegSegments<'_> {
    let is_jpeg = data.len() >= 4 && data[0..2] == [0xff, 0xd8];
    JpegSegments { data, pos: if is_jpeg { 2 } else { data.len() }, malformed: false }
}

impl Iterator for JpegSegments<'_> {
    type Item = JpegSegment;

    fn next(&mut self) -> Option<JpegSegment> {
        let data = self.data;
        loop {
            if self.pos + 4 > data.len() { return None; }
            let start = self.pos;
            let mut at = start;
            if data[at] != 0xff { return self.stop(true); }
            while at < data.len() && data[at] == 0xff { at += 1; }
            if at >= data.len() { return self.stop(true); }
            let marker = data[at];
            at += 1;
            if marker == 0xda || marker == 0xd9 { return self.stop(false); }
            if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
                self.pos = at;
                continue;
            }
            if at + 2 > data.len() { return self.stop(true); }
            let length = u16::from_be_bytes([data[at], data[at + 1]]) as usize;
            if length < 2 || at + length > data.len() { return self.stop(true); }
            self.pos = at + length;
            return Some(JpegSegment { start, end: at + length, marker, payload: at + 2 });
        }
    }
}

impl JpegSegments<'_> {
    /// Termine le parcours (les appels suivants ne renvoient plus rien).
    fn stop(&mut self, malformed: bool) -> Option<JpegSegment> {
        self.pos = self.data.len();
        self.malformed = malformed;
        None
    }
}

pub(crate) fn read_embedded_jpeg_xmp(path: &Path) -> Option<String> {
    scan_jpeg_headers(path, true).xmp
}

/// Embedded XMP packet of a file: APP1 segment of a JPEG, or XMP item of a HEIC / HEIF.
pub(crate) fn read_embedded_xmp(path: &Path) -> Option<String> {
    // Video: never read an embedded XMP packet (costly on large files); only the sidecar counts.
    if crate::video::is_video_path(path) { return None; }
    if crate::heif::is_heif_path(path) { crate::heif::read_xmp(path) } else { read_embedded_jpeg_xmp(path) }
}

/// XMP `tiff:Orientation` (1 to 8) of a packet, None if absent or invalid.
fn xmp_orientation(xml: &str) -> Option<u32> {
    xmp_value(xml, &["tiff:Orientation"]).and_then(|value| value.trim().parse::<u32>().ok()).filter(|value| (1..=8).contains(value))
}

/// XMP `tiff:Orientation` of an image: in sidecar-only mode an existing sidecar wins; otherwise embedded JPEG XMP first, then sidecar (see orientation.rs).
pub(crate) fn read_xmp_orientation(path: &Path) -> Option<u32> {
    if crate::exiftool::sidecar_only() {
        if let Some(text) = read_sidecar(path) {
            return xmp_orientation(&text);
        }
    }
    if crate::orientation::kind_of(path) == crate::orientation::Kind::Jpeg {
        if let Some(value) = read_embedded_jpeg_xmp(path).as_deref().and_then(xmp_orientation) { return Some(value); }
    }
    read_sidecar(path).as_deref().and_then(xmp_orientation)
}

/// Fields extracted from JPEG header segments in a single streamed pass: embedded XMP packet,
/// IPTC (keywords 2:25, ObjectName 2:05, Caption 2:120, By-line 2:80, Copyright 2:116, Credit 2:110),
/// and JPEG comment (COM).
#[derive(Default)]
struct JpegFields {
    xmp: Option<String>,
    keywords: Vec<String>,
    object_name: Option<String>,
    caption: Option<String>,
    comment: Option<String>,
    by_lines: Vec<String>,
    copyright: Option<String>,
    credit: Option<String>,
    date_created: Option<String>,
    time_created: Option<String>,
}

/// Text of a binary field: UTF-8 if valid, otherwise Latin-1 (legacy JPEG comments).
fn text_from_bytes(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
    }
}

const MAX_JPEG_HEADER_BYTES: usize = 16 * 1024 * 1024;
const MAX_JPEG_SEGMENTS: usize = 4096;

/// Reads the bytes following `expected` within a `payload_len`-byte segment, or skips the payload on mismatch.
fn read_prefixed_payload<const N: usize>(reader: &mut BufReader<fs::File>, payload_len: usize, expected: &[u8; N]) -> std::io::Result<Option<Vec<u8>>> {
    if payload_len < N { reader.seek_relative(payload_len as i64)?; return Ok(None); }
    let mut prefix = [0u8; N];
    reader.read_exact(&mut prefix)?;
    let rest = payload_len - N;
    if &prefix != expected { reader.seek_relative(rest as i64)?; return Ok(None); }
    let mut data = vec![0u8; rest];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}

/// Streams JPEG header segments up to SOS (0xDA) or EOI (0xD9), skipping unused payloads via
/// `seek_relative`. Returns immediately after checking the 2-byte SOI (`FF D8`) on non-JPEG files.
fn scan_jpeg_headers(path: &Path, xmp_only: bool) -> JpegFields {
    let mut fields = JpegFields::default();
    let Ok(mut file) = fs::File::open(path) else { return fields; };
    let mut header = [0u8; 2];
    if file.read_exact(&mut header).is_err() || header != [0xff, 0xd8] { return fields; }
    let mut reader = BufReader::new(file);
    let (mut bytes_seen, mut segments, mut xmp_seen) = (2usize, 0usize, false);
    while segments < MAX_JPEG_SEGMENTS && bytes_seen < MAX_JPEG_HEADER_BYTES {
        let mut byte = [0u8; 1];
        if reader.read_exact(&mut byte).is_err() || byte[0] != 0xff { break; }
        bytes_seen += 1;
        while byte[0] == 0xff {
            if bytes_seen >= MAX_JPEG_HEADER_BYTES || reader.read_exact(&mut byte).is_err() { return fields; }
            bytes_seen += 1;
        }
        let marker = byte[0];
        if marker == 0xda || marker == 0xd9 { break; }
        segments += 1;
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) { continue; }
        if reader.read_exact(&mut header).is_err() { break; }
        let length = u16::from_be_bytes(header) as usize;
        if length < 2 || bytes_seen.saturating_add(length) > MAX_JPEG_HEADER_BYTES { break; }
        bytes_seen += length;
        let payload_len = length - 2;
        match marker {
            0xe1 if !xmp_seen => {
                let Ok(matched) = read_prefixed_payload(&mut reader, payload_len, JPEG_XMP_HEADER) else { break; };
                if let Some(packet) = matched {
                    xmp_seen = true;
                    fields.xmp = String::from_utf8(packet).ok();
                    if xmp_only { break; }
                }
            }
            0xfe if !xmp_only && fields.comment.is_none() => {
                let mut data = vec![0u8; payload_len];
                if reader.read_exact(&mut data).is_err() { break; }
                fields.comment = clean_text(&text_from_bytes(&data));
            }
            0xed if !xmp_only => {
                let Ok(matched) = read_prefixed_payload(&mut reader, payload_len, PHOTOSHOP_HEADER) else { break; };
                if let Some(data) = matched { parse_jpeg_iptc(&data, &mut fields); }
            }
            _ => if reader.seek_relative(payload_len as i64).is_err() { break; },
        }
    }
    fields
}

/// Iterates over valid IPTC (0x1C) datasets in `iptc`, yielding `(record, dataset, value)`.
fn for_each_iptc_dataset(iptc: &[u8], mut visit: impl FnMut(u8, u8, &[u8])) {
    let mut q = 0;
    while q + 5 <= iptc.len() {
        if iptc[q] != 0x1c { q += 1; continue; }
        let (record, dataset) = (iptc[q + 1], iptc[q + 2]);
        let mut value_len = u16::from_be_bytes([iptc[q + 3], iptc[q + 4]]) as usize;
        let mut header = 5;
        if value_len & 0x8000 != 0 {
            let n = value_len & 0x7fff;
            if n == 0 || n > 4 || q + 5 + n > iptc.len() { break; }
            value_len = 0;
            for byte in &iptc[q + 5..q + 5 + n] { value_len = (value_len << 8) | *byte as usize; }
            header += n;
        }
        if q + header + value_len > iptc.len() { break; }
        visit(record, dataset, &iptc[q + header..q + header + value_len]);
        q += header + value_len;
    }
}

/// Parses Photoshop 8BIM IPTC record-2 datasets into `fields`.
fn parse_jpeg_iptc(payload: &[u8], fields: &mut JpegFields) {
    let (resources, _) = parse_photoshop_resources(payload);
    for iptc in resources.iter().filter(|resource| resource.id == IPTC_RESOURCE_ID).map(|resource| resource.data.as_slice()) {
        for_each_iptc_dataset(iptc, |record, dataset, value| match (record, dataset) {
            (2, 25) => {
                let word = String::from_utf8_lossy(value).trim().to_string();
                if !word.is_empty() && !fields.keywords.contains(&word) { fields.keywords.push(word); }
            }
            (2, 5) if fields.object_name.is_none() => fields.object_name = clean_text(&String::from_utf8_lossy(value)),
            (2, 120) if fields.caption.is_none() => fields.caption = clean_text(&String::from_utf8_lossy(value)),
            (2, 80) => if let Some(name) = clean_title(&String::from_utf8_lossy(value)) { fields.by_lines.push(name); },
            (2, 116) if fields.copyright.is_none() => fields.copyright = clean_title(&String::from_utf8_lossy(value)),
            (2, 110) if fields.credit.is_none() => fields.credit = clean_title(&String::from_utf8_lossy(value)),
            (2, 55) if fields.date_created.is_none() => fields.date_created = clean_title(&String::from_utf8_lossy(value)),
            (2, 60) if fields.time_created.is_none() => fields.time_created = clean_title(&String::from_utf8_lossy(value)),
            _ => {}
        });
    }
}

/// Contenu XMP utile d'un fichier (paquet intégré, puis sidecar pour ce qui manque).
#[derive(Default)]
struct ParsedXmp {
    /// Sources XMP de la note, dans l'ordre de `RATING_SOURCE_IDS` (les trois premières).
    ratings: [Option<i32>; 3],
    /// Sources XMP de la couleur, dans l'ordre de `COLOR_SOURCE_IDS`.
    colors: [Option<&'static str>; 3],
    /// Sources XMP du fanion pick, dans l'ordre de `PICK_SOURCE_IDS`.
    picks: [Option<&'static str>; 3],
    keywords: String,
    keyword_paths: Vec<Vec<String>>,
    /// Sources XMP du titre, dans l'ordre de `TITLE_SOURCE_IDS` (les deux premières).
    titles: [Option<String>; 2],
    /// Sources XMP de la description, dans l'ordre de `DESCRIPTION_SOURCE_IDS` (les quatre premières).
    descriptions: [Option<String>; 4],
    /// Coordonnées GPS XMP (exif:GPSLatitude / exif:GPSLongitude).
    gps: Option<(f64, f64)>,
    /// Flash XMP (exif:Fired), utilisé quand le tag EXIF Flash est absent.
    flash: Option<bool>,
    /// Zones de visage (None : lecture des visages désactivée).
    face_regions: Option<Vec<crate::faces::FaceRegion>>,
    /// XMP `tiff:Orientation` (see orientation.rs): embedded packet first, then sidecar.
    orientation: Option<u32>,
    /// Sources XMP de l'auteur et des droits (les autres emplacements des tableaux sont remplis par `read_exif`).
    rights: RightsSources,
    /// Structure XMP `Iptc4xmpCore:CreatorContactInfo` (paquet intégré, sinon sidecar).
    contact: Option<ContactInfo>,
    /// XMP date sources in `DATE_SOURCE_IDS` order (first three: `exif:DateTimeOriginal`, `photoshop:DateCreated`, `xmp:CreateDate`).
    dates: [Option<(String, Option<String>)>; 3],
    /// XMP lens sources in `LENS_SOURCE_IDS` order (`exifEX:LensModel`, `aux:Lens`).
    lenses: [Option<String>; 2],
    /// XMP camera make (`tiff:Make`) and model (`tiff:Model`).
    camera_make: Option<String>,
    camera_model: Option<String>,
    /// XMP focal length (`exif:FocalLength`), formatted canonically.
    focal_length: Option<String>,
}

fn parse_xmp_sources(embedded: Option<String>, sidecar: Option<String>) -> ParsedXmp {
    let mut keywords = Vec::new();
    let mut hierarchical: Vec<Vec<String>> = Vec::new();
    let mut ratings: [Option<i32>; 3] = Default::default();
    let mut colors: [Option<&'static str>; 3] = Default::default();
    let mut picks: [Option<&'static str>; 3] = Default::default();
    let mut titles: [Option<String>; 2] = Default::default();
    let mut descriptions: [Option<String>; 4] = Default::default();
    let mut gps: Option<(f64, f64)> = None;
    let mut flash: Option<bool> = None;
    let mut orientation: Option<u32> = None;
    let mut rights = RightsSources::default();
    let mut contact: Option<ContactInfo> = None;
    let mut dates: [Option<(String, Option<String>)>; 3] = Default::default();
    let mut lenses: [Option<String>; 2] = Default::default();
    let mut camera_make: Option<String> = None;
    let mut camera_model: Option<String> = None;
    let mut focal_length: Option<String> = None;
    // Zones de visage : celles du paquet intégré, sinon celles du sidecar (pas de mélange des deux).
    let read_faces = crate::faces::reading_enabled();
    let mut face_regions: Vec<crate::faces::FaceRegion> = Vec::new();
    // Note, couleur, titre et description : chaque source manquante du paquet intégré est cherchée dans le sidecar.
    let mut read_sources = |xml: &str| {
        for (slot, value) in ratings.iter_mut().zip(xmp_ratings(xml)) {
            if slot.is_none() { *slot = value; }
        }
        for (slot, value) in colors.iter_mut().zip(xmp_colors(xml)) {
            if slot.is_none() { *slot = value; }
        }
        for (slot, value) in picks.iter_mut().zip(xmp_picks(xml)) {
            if slot.is_none() { *slot = value; }
        }
        for (slot, name) in titles.iter_mut().zip(XMP_TITLE_PROPERTIES) {
            if slot.is_none() { *slot = xmp_text(xml, name); }
        }
        for (slot, name) in descriptions.iter_mut().zip(XMP_DESCRIPTION_PROPERTIES) {
            if slot.is_none() { *slot = xmp_text(xml, name); }
        }
        if gps.is_none() { gps = xmp_gps(xml); }
        if flash.is_none() { flash = xmp_flash_fired(xml); }
        if orientation.is_none() { orientation = xmp_orientation(xml); }
        // Auteur et droits : chaque source manquante du paquet intégré est cherchée dans le sidecar.
        if rights.author[0].is_none() { rights.author[0] = xmp_creators(xml); }
        if rights.author[1].is_none() {
            rights.author[1] = xmp_text(xml, "tiff:Artist").map(|text| split_authors(&text).join("; ")).filter(|text| !text.is_empty());
        }
        if rights.copyright[0].is_none() { rights.copyright[0] = xmp_text(xml, "dc:rights"); }
        if rights.copyright[1].is_none() { rights.copyright[1] = xmp_text(xml, "tiff:Copyright"); }
        if rights.credit[0].is_none() { rights.credit[0] = xmp_text(xml, "photoshop:Credit"); }
        if rights.usage_terms[0].is_none() { rights.usage_terms[0] = xmp_text(xml, "xmpRights:UsageTerms"); }
        if contact.is_none() { contact = parse_contact_info(xml); }
        for (slot, name) in dates.iter_mut().zip(XMP_DATE_PROPERTIES) {
            if slot.is_none() {
                *slot = xmp_value(xml, &[name]).and_then(|raw| parse_metadata_date(&xml_unescape(&raw)));
            }
        }
        if lenses[0].is_none() {
            lenses[0] = xmp_value(xml, &["exifEX:LensModel", "exifex:LensModel"])
                .and_then(|raw| clean_title(&decode_xml_entities(&raw)));
        }
        if lenses[1].is_none() {
            lenses[1] = xmp_value(xml, &["aux:Lens"])
                .and_then(|raw| clean_title(&decode_xml_entities(&raw)));
        }
        if camera_make.is_none() {
            camera_make = xmp_value(xml, &["tiff:Make"])
                .and_then(|raw| clean_title(&decode_xml_entities(&raw)));
        }
        if camera_model.is_none() {
            camera_model = xmp_value(xml, &["tiff:Model"])
                .and_then(|raw| clean_title(&decode_xml_entities(&raw)));
        }
        if focal_length.is_none() {
            focal_length = xmp_value(xml, &["exif:FocalLength"])
                .and_then(|raw| parse_focal_mm(&decode_xml_entities(&raw)))
                .map(format_focal_mm);
        }
    };
    // The embedded packet takes precedence when present; the sidecar fills in missing fields.
    if let Some(embedded) = embedded {
        keywords = parse_xmp_subjects(&embedded);
        hierarchical = parse_hierarchical_keywords(&embedded);
        if read_faces { face_regions = crate::faces::parse_regions(&embedded); }
        read_sources(&embedded);
    }
    if let Some(text) = sidecar {
        if keywords.is_empty() { keywords = parse_xmp_subjects(&text); }
        if hierarchical.is_empty() { hierarchical = parse_hierarchical_keywords(&text); }
        if read_faces && face_regions.is_empty() { face_regions = crate::faces::parse_regions(&text); }
        read_sources(&text);
    }
    ParsedXmp {
        ratings,
        colors,
        picks,
        keywords: keywords.join(", "),
        keyword_paths: hierarchical,
        titles,
        descriptions,
        gps,
        flash,
        face_regions: read_faces.then_some(face_regions),
        orientation,
        rights,
        contact,
        dates,
        lenses,
        camera_make,
        camera_model,
        focal_length,
    }
}

// ---------------------------------------------------------------------------
// Coordonnées GPS : lues dans l'EXIF et dans le XMP (exif:GPSLatitude / exif:GPSLongitude), la première source valide dans l'ordre de
// priorité réglé l'emporte. Jamais écrites.
// ---------------------------------------------------------------------------

/// Coordonnées utilisables : nombres finis dans les bornes, et pas exactement (0, 0), valeur écrite par des appareils sans position.
pub(crate) fn valid_gps(latitude: f64, longitude: f64) -> Option<(f64, f64)> {
    let in_range = latitude.is_finite() && longitude.is_finite() && latitude.abs() <= 90.0 && longitude.abs() <= 180.0;
    (in_range && !(latitude == 0.0 && longitude == 0.0)).then_some((latitude, longitude))
}

// ---------------------------------------------------------------------------
// Flash : tag EXIF Flash (0x9209), entier 16 bits dont le bit 0 indique que le flash s'est déclenché (les autres bits décrivent le retour de
// lumière, le mode, l'absence de flash et les yeux rouges). Lu seulement ; XMP exif:Fired en repli.
// ---------------------------------------------------------------------------

/// Le flash s'est-il déclenché ? (bit 0 du tag Flash : 0x19, 0x05, 0x01… oui ; 0x00, 0x10, 0x18, 0x20… non)
pub(crate) fn flash_fired(value: u32) -> bool {
    value & 1 == 1
}

/// Valeur XMP exif:Fired (« True » / « False », attribut ou élément de la structure exif:Flash).
fn xmp_flash_fired(xml: &str) -> Option<bool> {
    let value = xmp_value(xml, &["exif:Fired"])?;
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Coordonnée EXIF : degrés, minutes, secondes (trois rationnels) et référence (N/S ou E/W), en degrés décimaux signés.
fn exif_gps_coordinate(exif: &exif::Exif, value_tag: Tag, ref_tag: Tag, negative_ref: u8) -> Option<f64> {
    let Value::Rational(ref parts) = exif.get_field(value_tag, In::PRIMARY)?.value else { return None; };
    if parts.is_empty() || parts.iter().any(|part| part.denom == 0) { return None; }
    let degrees = parts.iter().take(3).zip([1.0, 60.0, 3600.0]).map(|(part, divisor)| part.to_f64() / divisor).sum::<f64>();
    // Référence absente : la valeur est prise telle quelle (positive : nord ou est).
    let negative = match exif.get_field(ref_tag, In::PRIMARY).map(|field| &field.value) {
        Some(Value::Ascii(texts)) => texts.first().and_then(|text| text.first()).is_some_and(|letter| letter.to_ascii_uppercase() == negative_ref),
        _ => false,
    };
    Some(if negative { -degrees } else { degrees })
}

fn exif_gps(exif: &exif::Exif) -> Option<(f64, f64)> {
    let latitude = exif_gps_coordinate(exif, Tag::GPSLatitude, Tag::GPSLatitudeRef, b'S')?;
    let longitude = exif_gps_coordinate(exif, Tag::GPSLongitude, Tag::GPSLongitudeRef, b'W')?;
    valid_gps(latitude, longitude)
}

/// Coordonnée XMP : « DDD,MM,SSk » ou « DDD,MM.mmk » (k = N, S, E ou W, forme de la norme XMP), ou nombre décimal signé (écrit par certains outils).
pub(crate) fn parse_xmp_gps_coordinate(text: &str) -> Option<f64> {
    let text = text.trim();
    let last = text.chars().last()?;
    let (body, sign) = match last.to_ascii_uppercase() {
        'N' | 'E' => (&text[..text.len() - 1], 1.0),
        'S' | 'W' => (&text[..text.len() - 1], -1.0),
        _ => return text.parse::<f64>().ok(),
    };
    let parts: Vec<f64> = body.split(',').map(|part| part.trim().parse::<f64>()).collect::<Result<_, _>>().ok()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|part| *part < 0.0) { return None; }
    let degrees = parts.iter().zip([1.0, 60.0, 3600.0]).map(|(part, divisor)| part / divisor).sum::<f64>();
    Some(sign * degrees)
}

fn xmp_gps(xml: &str) -> Option<(f64, f64)> {
    let latitude = parse_xmp_gps_coordinate(&xmp_value(xml, &["exif:GPSLatitude"])?)?;
    let longitude = parse_xmp_gps_coordinate(&xmp_value(xml, &["exif:GPSLongitude"])?)?;
    valid_gps(latitude, longitude)
}

// ---------------------------------------------------------------------------
// Titre et description : plusieurs sources par fichier, la première non vide dans l'ordre de priorité réglé (Paramètres, onglet Métadonnées)
// l'emporte. Toutes sont écrites (voir write_metadata et exiftool.rs).
// ---------------------------------------------------------------------------

/// Sources du titre (identifiants côté interface), ordre par défaut : XMP dc:title, XMP acdsee:caption, IPTC `ObjectName`, EXIF `XPTitle`.
pub const TITLE_SOURCE_IDS: [&str; 4] = ["xmp-dc", "xmp-acdsee", "iptc", "exif-xp"];
/// Sources de la description, ordre par défaut : XMP dc:description, exif:UserComment, tiff:ImageDescription, acdsee:notes, commentaire JPEG,
/// EXIF `ImageDescription`, EXIF `UserComment`, EXIF `XPComment`, IPTC Caption.
pub const DESCRIPTION_SOURCE_IDS: [&str; 9] = ["xmp-dc", "xmp-exif", "xmp-tiff", "xmp-acdsee", "jpeg-comment", "exif-image", "exif-user-comment", "exif-xp", "iptc"];
const XMP_TITLE_PROPERTIES: [&str; 2] = ["dc:title", "acdsee:caption"];
const XMP_DESCRIPTION_PROPERTIES: [&str; 4] = ["dc:description", "exif:UserComment", "tiff:ImageDescription", "acdsee:notes"];
/// Sources de la note, ordre par défaut : XMP xmp:Rating, MicrosoftPhoto:Rating, acdsee:rating, EXIF Rating, EXIF `RatingPercent`.
pub const RATING_SOURCE_IDS: [&str; 5] = ["xmp", "microsoft", "acdsee", "exif", "exif-percent"];
/// Sources de la couleur, ordre par défaut : XMP xmp:Label, digiKam:ColorLabel, photoshop:Urgency.
pub const COLOR_SOURCE_IDS: [&str; 3] = ["xmp-label", "digikam", "urgency"];
/// Sources du fanion pick, ordre par défaut : digiKam:PickLabel, xmpDM:pick (Lightroom), xmpDM:good.
pub const PICK_SOURCE_IDS: [&str; 3] = ["digikam", "xmpdm-pick", "xmpdm-good"];
/// Sources des coordonnées GPS (les identifiants ne donnent pas l'ordre de priorité) : EXIF (`GPSLatitude` / `GPSLongitude`), XMP exif:GPSLatitude /
/// exif:GPSLongitude (intégré, puis sidecar). Ordre par défaut : XMP avant EXIF, seul le XMP étant écrit par tous les chemins d'écriture
/// (mode Carte) ; une position écrite en XMP est ainsi toujours relue, même si l'EXIF du fichier en contient une autre.
pub const GPS_SOURCE_IDS: [&str; 2] = ["exif", "xmp"];
/// Date-taken sources in default priority order: XMP before EXIF so sidecars override embedded EXIF on RAW/PNG/sidecar-only files.
pub const DATE_SOURCE_IDS: [&str; 6] = ["xmp-exif", "xmp-photoshop", "xmp-xmp", "exif-original", "exif-digitized", "iptc"];
const XMP_DATE_PROPERTIES: [&str; 3] = ["exif:DateTimeOriginal", "photoshop:DateCreated", "xmp:CreateDate"];
/// Lens model sources in default priority order: XMP before EXIF so sidecars override embedded EXIF on RAW/PNG/sidecar-only files.
pub const LENS_SOURCE_IDS: [&str; 3] = ["xmp-exifex", "xmp-aux", "exif"];
/// Camera make/model sources in default priority order: XMP before EXIF.
pub const CAMERA_SOURCE_IDS: [&str; 2] = ["xmp-tiff", "exif"];
/// Focal length sources in default priority order: XMP before EXIF.
pub const FOCAL_SOURCE_IDS: [&str; 2] = ["xmp-exif", "exif"];
static DATE_PRIORITY: std::sync::RwLock<[usize; 6]> = std::sync::RwLock::new([0, 1, 2, 3, 4, 5]);
static LENS_PRIORITY: std::sync::RwLock<[usize; 3]> = std::sync::RwLock::new([0, 1, 2]);
static CAMERA_PRIORITY: std::sync::RwLock<[usize; 2]> = std::sync::RwLock::new([0, 1]);
static FOCAL_PRIORITY: std::sync::RwLock<[usize; 2]> = std::sync::RwLock::new([0, 1]);
static GPS_PRIORITY: std::sync::RwLock<[usize; 2]> = std::sync::RwLock::new([1, 0]);
static RATING_PRIORITY: std::sync::RwLock<[usize; 5]> = std::sync::RwLock::new([0, 1, 2, 3, 4]);
static COLOR_PRIORITY: std::sync::RwLock<[usize; 3]> = std::sync::RwLock::new([0, 1, 2]);
static PICK_PRIORITY: std::sync::RwLock<[usize; 3]> = std::sync::RwLock::new([0, 1, 2]);
static TITLE_PRIORITY: std::sync::RwLock<[usize; 4]> = std::sync::RwLock::new([0, 1, 2, 3]);
static DESCRIPTION_PRIORITY: std::sync::RwLock<[usize; 9]> = std::sync::RwLock::new([0, 1, 2, 3, 4, 5, 6, 7, 8]);

/// Valeur de chaque source, dans l'ordre de `TITLE_SOURCE_IDS` et `DESCRIPTION_SOURCE_IDS` (None : absente ou vide).
#[derive(Default, Clone, Debug)]
pub struct TextSources {
    pub title: [Option<String>; 4],
    pub description: [Option<String>; 9],
}

// ---------------------------------------------------------------------------
// Auteur et droits : cinq champs (auteur, mention de copyright, crédit, conditions d'utilisation, e-mail de l'auteur), chacun lu dans plusieurs
// sources (la première non vide dans l'ordre de priorité réglé l'emporte) et écrit dans toutes (voir MetadataUpdate et exiftool::metadata_args).
// ---------------------------------------------------------------------------

/// Sources de l'auteur, ordre par défaut : XMP dc:creator, XMP tiff:Artist, IPTC By-line, EXIF Artist.
pub const AUTHOR_SOURCE_IDS: [&str; 4] = ["xmp-dc", "xmp-tiff", "iptc", "exif"];
/// Sources de la mention de copyright, ordre par défaut : XMP dc:rights, XMP tiff:Copyright, IPTC `CopyrightNotice`, EXIF Copyright.
pub const COPYRIGHT_SOURCE_IDS: [&str; 4] = ["xmp-dc", "xmp-tiff", "iptc", "exif"];
/// Sources du crédit, ordre par défaut : XMP photoshop:Credit, IPTC Credit.
pub const CREDIT_SOURCE_IDS: [&str; 2] = ["xmp-photoshop", "iptc"];
/// Source des conditions d'utilisation : XMP xmpRights:UsageTerms.
pub const USAGE_TERMS_SOURCE_IDS: [&str; 1] = ["xmp-rights"];
/// Source de l'e-mail de l'auteur : XMP Iptc4xmpCore:CreatorContactInfo / `CiEmailWork`.
pub const AUTHOR_EMAIL_SOURCE_IDS: [&str; 1] = ["xmp-iptc-core"];
static AUTHOR_PRIORITY: std::sync::RwLock<[usize; 4]> = std::sync::RwLock::new([0, 1, 2, 3]);
static COPYRIGHT_PRIORITY: std::sync::RwLock<[usize; 4]> = std::sync::RwLock::new([0, 1, 2, 3]);
static CREDIT_PRIORITY: std::sync::RwLock<[usize; 2]> = std::sync::RwLock::new([0, 1]);
static USAGE_TERMS_PRIORITY: std::sync::RwLock<[usize; 1]> = std::sync::RwLock::new([0]);
static AUTHOR_EMAIL_PRIORITY: std::sync::RwLock<[usize; 1]> = std::sync::RwLock::new([0]);

/// Auteurs et droits retenus à la lecture (colonnes `author`, `copyright`, `credit`, `usage_terms` et `author_email` de la base). Plusieurs auteurs :
/// « A; B ».
#[derive(Default, Clone, Debug, PartialEq, serde::Serialize)]
pub struct Rights {
    pub author: String,
    pub copyright: String,
    pub credit: String,
    pub usage_terms: String,
    pub author_email: String,
}

/// Valeur de chaque source des champs d'auteur et de droits, dans l'ordre des `*_SOURCE_IDS` (None : absente ou vide).
#[derive(Default, Clone, Debug)]
pub struct RightsSources {
    pub author: [Option<String>; 4],
    pub copyright: [Option<String>; 4],
    pub credit: [Option<String>; 2],
    pub usage_terms: [Option<String>; 1],
    pub author_email: [Option<String>; 1],
}

/// Structure XMP `Iptc4xmpCore:CreatorContactInfo` (coordonnées du créateur). L'interface n'en modifie que l'e-mail, mais toute la structure est lue
/// et réécrite pour que les autres champs (adresse, téléphone, site web) ne soient jamais perdus.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct ContactInfo {
    /// `CiAdrExtadr`, `CiAdrCity`, `CiAdrRegion`, `CiAdrPcode`, `CiAdrCtry`.
    pub address: String,
    pub city: String,
    pub region: String,
    pub postal_code: String,
    pub country: String,
    /// `CiTelWork`, `CiEmailWork`, `CiUrlWork`.
    pub phone: String,
    pub email: String,
    pub url: String,
}

/// Auteurs d'une saisie : séparés par « ; », espaces de début et de fin retirés, entrées vides écartées.
pub(crate) fn split_authors(text: &str) -> Vec<String> {
    text.split(';').filter_map(clean_title).collect()
}

/// Auteurs de `dc:creator` (liste ordonnée `rdf:Seq`, ou texte simple écrit par certains outils), sous la forme « A; B ».
fn xmp_creators(xml: &str) -> Option<String> {
    let items = xmp_list_items(xml, "creator");
    let authors: Vec<String> = if items.is_empty() {
        xmp_text(xml, "dc:creator").iter().flat_map(|text| split_authors(text)).collect()
    } else {
        items.iter().flat_map(|item| split_authors(item)).collect()
    };
    (!authors.is_empty()).then(|| authors.join("; "))
}

/// Contenu de la première propriété XMP de nom local `local_name` écrite en élément (préfixe quelconque, casse ignorée) ; None si absente ou vide.
fn xmp_struct_body<'a>(xml: &'a str, local_name: &str) -> Option<&'a str> {
    let lower = xml.to_ascii_lowercase(); // mêmes positions que `xml` : seuls les caractères ASCII changent
    let needle = format!(":{}", local_name.to_ascii_lowercase());
    let bytes = lower.as_bytes();
    let mut from = 0;
    while let Some(relative) = lower[from..].find(&needle) {
        let colon = from + relative;
        let name_end = colon + needle.len();
        from = name_end;
        let mut prefix_start = colon;
        while prefix_start > 0 && (bytes[prefix_start - 1].is_ascii_alphanumeric() || bytes[prefix_start - 1] == b'_' || bytes[prefix_start - 1] == b'-') { prefix_start -= 1; }
        if prefix_start == colon || prefix_start == 0 || bytes[prefix_start - 1] != b'<' { continue; }
        match bytes.get(name_end) {
            Some(b'>' | b'/') => {}
            Some(next) if next.is_ascii_whitespace() => {}
            _ => continue,
        }
        let open_end = name_end + lower[name_end..].find('>')?;
        if bytes[open_end - 1] == b'/' { continue; }
        let closing = format!("</{}{}", &lower[prefix_start..colon], needle);
        let close = open_end + 1 + lower[open_end + 1..].find(&closing)?;
        return Some(&xml[open_end + 1..close]);
    }
    None
}

/// Valeur du champ de nom local `local_name` dans le contenu d'une structure XMP, écrit en attribut (`pfx:Nom="…"`) ou en élément
/// (`<pfx:Nom>…</pfx:Nom>`), préfixe quelconque. None si absent ou vide.
fn xml_local_value(body: &str, local_name: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    let needle = format!(":{}", local_name.to_ascii_lowercase());
    let bytes = lower.as_bytes();
    let mut from = 0;
    while let Some(relative) = lower[from..].find(&needle) {
        let colon = from + relative;
        let name_end = colon + needle.len();
        from = name_end;
        let mut prefix_start = colon;
        while prefix_start > 0 && (bytes[prefix_start - 1].is_ascii_alphanumeric() || bytes[prefix_start - 1] == b'_' || bytes[prefix_start - 1] == b'-') { prefix_start -= 1; }
        if prefix_start == colon || prefix_start == 0 { continue; }
        let lead = bytes[prefix_start - 1];
        let rest = &body[name_end..];
        if lead.is_ascii_whitespace() {
            // Attribut.
            let Some(rest) = rest.trim_start().strip_prefix('=') else { continue; };
            let rest = rest.trim_start();
            let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue; };
            let value = &rest[1..];
            let Some(end) = value.find(quote) else { continue; };
            return clean_text(&decode_xml_entities(&value[..end]));
        }
        if lead != b'<' { continue; }
        // Élément : le nom doit se terminer là (pas « CiEmailWorkX »).
        match rest.chars().next() {
            Some('>' | '/') => {}
            Some(next) if next.is_ascii_whitespace() => {}
            _ => continue,
        }
        let Some(open_end) = rest.find('>') else { continue; };
        if rest[..open_end].ends_with('/') { continue; }
        let text = &rest[open_end + 1..];
        let Some(end) = text.find('<') else { continue; };
        return clean_text(&decode_xml_entities(&text[..end]));
    }
    None
}

/// Structure `Iptc4xmpCore:CreatorContactInfo` d'un paquet XMP (champs en éléments ou en attributs d'un `rdf:Description` imbriqué).
fn parse_contact_info(xml: &str) -> Option<ContactInfo> {
    let body = xmp_struct_body(xml, "CreatorContactInfo")?;
    let value = |local_name: &str| xml_local_value(body, local_name).unwrap_or_default();
    Some(ContactInfo {
        address: value("CiAdrExtadr"),
        city: value("CiAdrCity"),
        region: value("CiAdrRegion"),
        postal_code: value("CiAdrPcode"),
        country: value("CiAdrCtry"),
        phone: value("CiTelWork"),
        email: value("CiEmailWork"),
        url: value("CiUrlWork"),
    })
}

/// Indices de `order` dans `ids` : chaque identifiant doit y figurer une fois.
pub(crate) fn order_indices<const N: usize>(ids: &[&str; N], order: &[String]) -> Result<[usize; N], String> {
    if order.len() != N { return Err("invalid_order".to_string()); }
    let mut indices = [0usize; N];
    for (rank, id) in order.iter().enumerate() {
        let Some(index) = ids.iter().position(|known| *known == id.as_str()) else { return Err("invalid_order".to_string()); };
        if indices[..rank].contains(&index) { return Err("invalid_order".to_string()); }
        indices[rank] = index;
    }
    Ok(indices)
}

/// Règle l'ordre de priorité à la lecture d'un type de métadonnée (`kind` : « keywords », « title », « description », « rating », « color »,
/// « pick », « gps », « faces », « author », « copyright », « credit », « usageTerms » ou « authorEmail ») : `order` liste une fois chacun des identifiants de ses sources (`HIERARCHY_IDS`, `TITLE_SOURCE_IDS`, `DESCRIPTION_SOURCE_IDS`,
/// `AUTHOR_SOURCE_IDS`, `COPYRIGHT_SOURCE_IDS`, `CREDIT_SOURCE_IDS`, `USAGE_TERMS_SOURCE_IDS`, `AUTHOR_EMAIL_SOURCE_IDS`,
/// `RATING_SOURCE_IDS`, `COLOR_SOURCE_IDS`, `PICK_SOURCE_IDS`, `GPS_SOURCE_IDS`, `faces::REGION_SOURCE_IDS`), du plus au moins prioritaire. Il s'applique aux prochaines lectures de fichiers (scan, relecture, synchronisation).
pub fn set_read_priority(kind: &str, order: &[String]) -> Result<(), String> {
    fn store<T>(lock: &std::sync::RwLock<T>, value: T) {
        *lock.write().unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    }
    match kind {
        "keywords" => store(&HIERARCHY_PRIORITY, order_indices(&HIERARCHY_IDS, order)?),
        "title" => store(&TITLE_PRIORITY, order_indices(&TITLE_SOURCE_IDS, order)?),
        "description" => store(&DESCRIPTION_PRIORITY, order_indices(&DESCRIPTION_SOURCE_IDS, order)?),
        "rating" => store(&RATING_PRIORITY, order_indices(&RATING_SOURCE_IDS, order)?),
        "color" => store(&COLOR_PRIORITY, order_indices(&COLOR_SOURCE_IDS, order)?),
        "pick" => store(&PICK_PRIORITY, order_indices(&PICK_SOURCE_IDS, order)?),
        "gps" => store(&GPS_PRIORITY, order_indices(&GPS_SOURCE_IDS, order)?),
        "faces" => store(&crate::faces::REGION_PRIORITY, order_indices(&crate::faces::REGION_SOURCE_IDS, order)?),
        "author" => store(&AUTHOR_PRIORITY, order_indices(&AUTHOR_SOURCE_IDS, order)?),
        "copyright" => store(&COPYRIGHT_PRIORITY, order_indices(&COPYRIGHT_SOURCE_IDS, order)?),
        "credit" => store(&CREDIT_PRIORITY, order_indices(&CREDIT_SOURCE_IDS, order)?),
        "usageTerms" => store(&USAGE_TERMS_PRIORITY, order_indices(&USAGE_TERMS_SOURCE_IDS, order)?),
        "authorEmail" => store(&AUTHOR_EMAIL_PRIORITY, order_indices(&AUTHOR_EMAIL_SOURCE_IDS, order)?),
        "dateTaken" => store(&DATE_PRIORITY, order_indices(&DATE_SOURCE_IDS, order)?),
        "lens" => store(&LENS_PRIORITY, order_indices(&LENS_SOURCE_IDS, order)?),
        "camera" => store(&CAMERA_PRIORITY, order_indices(&CAMERA_SOURCE_IDS, order)?),
        "focalLength" => store(&FOCAL_PRIORITY, order_indices(&FOCAL_SOURCE_IDS, order)?),
        _ => return Err("invalid_kind".to_string()),
    }
    Ok(())
}

/// Première source non vide dans l'ordre de priorité.
fn resolve_text<const N: usize>(values: &[Option<String>; N], priority: &[usize; N]) -> String {
    priority.iter().find_map(|index| values[*index].clone()).unwrap_or_default()
}

/// Texte nettoyé : fins de ligne unifiées (`\n`), caractères nuls et espaces de début et de fin retirés ; None s'il ne reste rien
/// (Capture One écrit par exemple une description faite d'espaces).
pub(crate) fn clean_text(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Titre : une seule ligne.
pub(crate) fn clean_title(text: &str) -> Option<String> {
    clean_text(&text.replace(['\r', '\n'], " "))
}

/// Descriptions par défaut d'appareils photo, sans intérêt : ignorées dans EXIF `ImageDescription`.
const CAMERA_DEFAULT_DESCRIPTIONS: [&str; 6] = ["OLYMPUS DIGITAL CAMERA", "SONY DSC", "DIGITAL CAMERA", "KONICA MINOLTA DIGITAL CAMERA", "MINOLTA DIGITAL CAMERA", "SAMSUNG DIGITAL CAMERA"];

pub(crate) fn clean_exif_description(text: &str) -> Option<String> {
    clean_text(text).filter(|value| !CAMERA_DEFAULT_DESCRIPTIONS.iter().any(|junk| value.eq_ignore_ascii_case(junk)))
}

/// Propriété texte d'un paquet XMP (`qualified_name`, ex. « dc:title ») : attribut, élément simple, ou liste de langues (`rdf:Alt`, valeur
/// `x-default` ou à défaut la première). None si absente ou vide.
fn xmp_text(xml: &str, qualified_name: &str) -> Option<String> {
    let opening = format!("<{qualified_name}");
    let mut from = 0;
    while let Some(relative) = xml[from..].find(&opening) {
        let start = from + relative;
        let name_end = start + opening.len();
        from = name_end;
        if !xml.as_bytes().get(name_end).is_some_and(|byte| *byte == b'>' || *byte == b'/' || byte.is_ascii_whitespace()) { continue; }
        let tag_end = xml_tag_end(xml, start)?;
        if xml.as_bytes()[tag_end - 1] == b'/' { return None; }
        let closing = format!("</{qualified_name}>");
        let close = tag_end + 1 + xml[tag_end + 1..].find(&closing)?;
        let body = &xml[tag_end + 1..close];
        if !body.contains("<rdf:li") { return clean_text(&decode_xml_entities(body)); }
        // Liste de langues : x-default, sinon la première entrée.
        let mut first: Option<String> = None;
        let mut rest = body;
        while let Some(li) = rest.find("<rdf:li") {
            let Some(li_tag_end) = rest[li..].find('>').map(|end| li + end) else { break; };
            let tag = &rest[li..li_tag_end];
            if tag.ends_with('/') { rest = &rest[li_tag_end + 1..]; continue; }
            let Some(item_end) = rest[li_tag_end + 1..].find("</rdf:li>").map(|end| li_tag_end + 1 + end) else { break; };
            let value = decode_xml_entities(&rest[li_tag_end + 1..item_end]);
            if tag.contains("x-default") { return clean_text(&value); }
            if first.is_none() { first = Some(value); }
            rest = &rest[item_end + "</rdf:li>".len()..];
        }
        return first.and_then(|value| clean_text(&value));
    }
    // Forme attribut : qualified_name="valeur" sur rdf:Description.
    let attribute = format!(" {qualified_name}=");
    let start = xml.find(&attribute)? + attribute.len();
    let quote = xml[start..].chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &xml[start + 1..];
    let end = body.find(quote)?;
    clean_text(&decode_xml_entities(&body[..end]))
}

/// Champ EXIF « XP » de Windows (`XPTitle`, `XPComment`, `XPKeywords`) : UTF-16 little-endian terminé par un zéro, en type Byte ou Undefined.
fn exif_xp_text(field: &exif::Field) -> Option<String> {
    let bytes = match &field.value {
        Value::Byte(bytes) | Value::Undefined(bytes, _) => bytes,
        _ => return None,
    };
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|unit| *unit != 0).collect();
    Some(String::from_utf16_lossy(&units))
}

/// EXIF `UserComment` : 8 octets de jeu de caractères (« ASCII », « UNICODE » = UTF-16 dans l'ordre d'octets du fichier, zéros = non précisé)
/// puis le texte.
fn exif_user_comment(field: &exif::Field, little_endian: bool) -> Option<String> {
    let Value::Undefined(bytes, _) = &field.value else { return None; };
    if bytes.len() < 8 { return None; }
    let (code, text) = bytes.split_at(8);
    if code == b"UNICODE\0" {
        let units: Vec<u16> = text.as_chunks::<2>().0.iter()
            .map(|pair| if little_endian { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) })
            .collect();
        return clean_text(&String::from_utf16_lossy(&units));
    }
    if code.starts_with(b"JIS") { return None; }
    clean_text(&text_from_bytes(text))
}

/// Couleur (clé stockée en base) -> valeur écrite dans xmp:Label.
const COLOR_LABELS: [(&str, &str); 9] = [
    ("red", "Red"), ("orange", "Orange"), ("yellow", "Yellow"), ("green", "Green"), ("blue", "Blue"),
    ("magenta", "Magenta"), ("grey", "Grey"), ("black", "Black"), ("white", "White"),
];

/// Convertit une valeur xmp:Label en clé de couleur (« none » si vide ou non reconnue, ex. « Approved »).
/// Lecture tolérante : insensible à la casse, « Gray » = « Grey », « Purple » (Lightroom) = « magenta ».
pub fn normalize_color_flag(label: &str) -> &'static str {
    match xml_unescape(label).trim().to_ascii_lowercase().as_str() {
        "red" => "red",
        "orange" => "orange",
        "yellow" => "yellow",
        "green" => "green",
        "blue" => "blue",
        "magenta" | "purple" => "magenta",
        "grey" | "gray" => "grey",
        "black" => "black",
        "white" => "white",
        _ => "none",
    }
}

/// Valeur à écrire dans xmp:Label pour une couleur : `Ok(None)` pour « none » (le label est retiré).
pub fn label_for_color_flag(flag: &str) -> Result<Option<&'static str>, String> {
    let normalized = normalize_color_flag(flag);
    if normalized == "none" {
        return if matches!(flag.trim().to_ascii_lowercase().as_str(), "" | "none") { Ok(None) } else { Err(format!("Couleur inconnue : {flag}")) };
    }
    Ok(COLOR_LABELS.iter().find(|(key, _)| *key == normalized).map(|(_, label)| *label))
}

/// Note en étoiles d'un pourcentage Microsoft (1, 25, 50, 75, 99 pour 1 à 5 étoiles ; valeurs intermédiaires arrondies à l'étoile la plus proche).
fn stars_from_percent(percent: i32) -> i32 {
    match percent {
        i32::MIN..=0 => 0,
        1..=12 => 1,
        13..=37 => 2,
        38..=62 => 3,
        63..=87 => 4,
        _ => 5,
    }
}

/// Couleur d'un numéro digiKam `ColorLabel` ou Photoshop Urgency (même table qu'à l'écriture, voir `color_to_urgency_and_digikam`) ; 0 = aucune.
fn color_from_number(number: i32) -> Option<&'static str> {
    match number {
        1 => Some("red"),
        2 => Some("orange"),
        3 => Some("yellow"),
        4 => Some("green"),
        5 => Some("blue"),
        6 => Some("magenta"),
        7 => Some("grey"),
        8 => Some("black"),
        9 => Some("white"),
        _ => None,
    }
}

/// Notes XMP d'un paquet, dans l'ordre de `RATING_SOURCE_IDS` : xmp:Rating (préfixe ancien « xap » accepté), MicrosoftPhoto:Rating (pourcentage),
/// acdsee:rating. Une note « rejetée » (-1) compte comme 0.
fn xmp_ratings(xml: &str) -> [Option<i32>; 3] {
    let number = |names: &[&str]| xmp_value(xml, names).and_then(|value| value.trim().parse::<i32>().ok());
    [
        number(&["xmp:Rating", "xap:Rating"]).map(|rating| rating.clamp(0, 5)),
        number(&["MicrosoftPhoto:Rating"]).map(stars_from_percent),
        number(&["acdsee:rating"]).map(|rating| rating.clamp(0, 5)),
    ]
}

/// Couleurs XMP d'un paquet, dans l'ordre de `COLOR_SOURCE_IDS` : xmp:Label (nom de couleur ; un libellé qui n'est pas une couleur est ignoré),
/// digiKam:ColorLabel, photoshop:Urgency (numéros).
fn xmp_colors(xml: &str) -> [Option<&'static str>; 3] {
    let number = |names: &[&str]| xmp_value(xml, names).and_then(|value| value.trim().parse::<i32>().ok());
    [
        xmp_value(xml, &["xmp:Label", "xap:Label"]).map(|label| normalize_color_flag(&label)).filter(|color| *color != "none"),
        number(&["digiKam:ColorLabel", "digikam:ColorLabel"]).and_then(color_from_number),
        number(&["photoshop:Urgency"]).and_then(color_from_number),
    ]
}

/// Fanion d'un numéro digiKam `PickLabel` : 0 aucun, 1 rejeté, 2 en attente, 3 accepté.
fn pick_from_digikam(number: i32) -> Option<&'static str> {
    match number {
        0 => Some("none"),
        1 => Some("rejected"),
        2 => Some("pending"),
        3 => Some("picked"),
        _ => None,
    }
}

/// Fanion d'un numéro xmpDM:pick (Lightroom) : -1 rejeté, 0 aucun, 1 retenu.
fn pick_from_xmpdm(number: i32) -> Option<&'static str> {
    match number {
        -1 => Some("rejected"),
        0 => Some("none"),
        1 => Some("picked"),
        _ => None,
    }
}

/// Fanions pick d'un paquet XMP, dans l'ordre de `PICK_SOURCE_IDS` : digiKam:PickLabel, xmpDM:pick, xmpDM:good (booléen : true = retenu,
/// false = rejeté). Une valeur 0 est une réponse explicite (« aucun fanion »), pas une absence : seule une propriété absente laisse la main à la source suivante.
fn xmp_picks(xml: &str) -> [Option<&'static str>; 3] {
    let number = |names: &[&str]| xmp_value(xml, names).and_then(|value| value.trim().parse::<i32>().ok());
    [
        number(&["digiKam:PickLabel", "digikam:PickLabel"]).and_then(pick_from_digikam),
        number(&["xmpDM:pick"]).and_then(pick_from_xmpdm),
        xmp_value(xml, &["xmpDM:good"]).and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
            "true" => Some("picked"),
            "false" => Some("rejected"),
            _ => None,
        }),
    ]
}

/// Rating, color and pick of a file, read as `read_exif` reads them (same sources, same merge, same read orders), without the rest:
/// used to check a marking write at a negligible cost.
/// - XMP: the streamed APP1 packet of a JPEG or XMP item of a HEIC, then the sidecar for the sources still missing;
/// - EXIF `Rating` / `RatingPercent` (Windows): JPEG only, and only if the internal writer does not ignore EXIF. In a RAW they are never
///   written (`ExifTool` writes to the sidecar): not read, so a RAW whose EXIF rating comes first in the read order is not checked on that source.
pub fn read_marking(path: &Path) -> ExifMetadata {
    read_marking_with(path, true)
}

pub(crate) fn read_marking_without_sidecar(path: &Path) -> ExifMetadata {
    read_marking_with(path, false)
}

fn read_marking_with(path: &Path, include_sidecar: bool) -> ExifMetadata {
    read_marking_with_mode(path, include_sidecar, crate::exiftool::sidecar_only())
}

pub(crate) fn read_marking_with_mode(path: &Path, include_sidecar: bool, sidecar_only: bool) -> ExifMetadata {
    let mut meta = ExifMetadata::default();
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    let jpeg = matches!(extension.as_str(), "jpg" | "jpeg");
    let sidecar = if include_sidecar { read_sidecar(path) } else { None };
    let sidecar_authoritative = sidecar_only && sidecar.is_some();
    let embedded = if sidecar_authoritative {
        None
    } else if jpeg {
        read_embedded_jpeg_xmp(path)
    } else if crate::heif::is_heif_path(path) {
        crate::heif::read_xmp(path)
    } else {
        None
    };
    for xml in [embedded, sidecar].into_iter().flatten() {
        for (slot, value) in meta.rating_sources.iter_mut().zip(xmp_ratings(&xml)) { if slot.is_none() { *slot = value; } }
        for (slot, value) in meta.color_sources.iter_mut().zip(xmp_colors(&xml)) { if slot.is_none() { *slot = value; } }
        for (slot, value) in meta.pick_sources.iter_mut().zip(xmp_picks(&xml)) { if slot.is_none() { *slot = value; } }
    }
    if jpeg && !sidecar_authoritative {
        // JPEG: the EXIF reader stops at the APP1 segment, at the start of the file.
        for exif in crate::thumbnails::read_exif_sources(path) {
            keep(&mut meta.rating_sources[3], exif.get_field(Tag(Context::Tiff, 0x4746), In::PRIMARY).and_then(|field| field.value.get_uint(0)).map(|rating| (rating as i32).clamp(0, 5)));
            keep(&mut meta.rating_sources[4], exif.get_field(Tag(Context::Tiff, 0x4749), In::PRIMARY).and_then(|field| field.value.get_uint(0)).map(|percent| stars_from_percent(percent as i32)));
        }
    }
    resolve_values(&mut meta);
    meta
}

/// Check after a marking write: the file, read back as the interface reads it (read orders included), must show each requested value
/// (`color_flag` and `pick` as sent by the interface). None if everything matches, otherwise the difference.
pub fn marking_mismatch(meta: &ExifMetadata, rating: Option<i32>, color_flag: Option<&str>, pick: Option<&str>) -> Option<String> {
    let mut differences = Vec::new();
    if let Some(rating) = rating {
        if meta.rating != rating.clamp(0, 5) { differences.push(format!("note {} au lieu de {rating}", meta.rating)); }
    }
    if let Some(flag) = color_flag {
        let expected = normalize_color_flag(flag);
        if meta.color_flag != expected { differences.push(format!("couleur « {} » au lieu de « {expected} »", meta.color_flag)); }
    }
    if let Some(expected) = pick {
        if meta.pick_flag != expected { differences.push(format!("fanion « {} » au lieu de « {expected} »", meta.pick_flag)); }
    }
    (!differences.is_empty()).then(|| format!("Le fichier relu ne contient pas la valeur écrite : {}", differences.join(", ")))
}

pub fn normalize_pick_flag(flag: &str) -> Result<&'static str, String> {
    match flag.trim().to_ascii_lowercase().as_str() {
        "" | "none" => Ok("none"),
        "pending" => Ok("pending"),
        "picked" => Ok("picked"),
        "rejected" => Ok("rejected"),
        _ => Err(format!("Fanion inconnu : {flag}")),
    }
}

/// Mots-clés à plat d'un paquet XMP (dc:subject).
fn parse_xmp_subjects(xml: &str) -> Vec<String> {
    let mut keywords = Vec::new();
    if let Some(start) = xml.find("<dc:subject") {
        if let Some(open_end) = xml[start..].find('>') {
            let body_start = start + open_end + 1;
            if let Some(close_rel) = xml[body_start..].find("</dc:subject>") {
                let body = &xml[body_start..body_start + close_rel];
                let mut rest = body;
                while let Some(li) = rest.find("<rdf:li") {
                    let Some(end_open) = rest[li..].find('>') else { break; };
                    let item_start = li + end_open + 1;
                    let Some(end_item) = rest[item_start..].find("</rdf:li>") else { break; };
                    let item = xml_unescape(rest[item_start..item_start + end_item].trim());
                    if !item.is_empty() && !keywords.contains(&item) { keywords.push(item); }
                    rest = &rest[item_start + end_item + 9..];
                }
            }
        }
    }
    keywords
}

/// Éléments `rdf:li` de la première propriété XMP de nom local `local_name` (ex. « `TagsList` »), quel que soit le préfixe de namespace utilisé
/// par le logiciel qui a écrit le fichier (digiKam, digikam…). Casse du nom ignorée. Liste vide si la propriété est absente ou vide.
fn xmp_list_items(xml: &str, local_name: &str) -> Vec<String> {
    let lower = xml.to_ascii_lowercase(); // mêmes positions que `xml` : seuls les caractères ASCII changent
    let needle = format!(":{}", local_name.to_ascii_lowercase());
    let bytes = lower.as_bytes();
    let mut from = 0;
    while let Some(relative) = lower[from..].find(&needle) {
        let colon = from + relative;
        let name_end = colon + needle.len();
        from = name_end;
        // Doit être une balise ouvrante : « <préfixe:Nom ».
        let mut prefix_start = colon;
        while prefix_start > 0 && (bytes[prefix_start - 1].is_ascii_alphanumeric() || bytes[prefix_start - 1] == b'_' || bytes[prefix_start - 1] == b'-') { prefix_start -= 1; }
        if prefix_start == colon || prefix_start == 0 || bytes[prefix_start - 1] != b'<' { continue; }
        // Le nom doit se terminer là (pas « TagsListX »).
        match bytes.get(name_end) {
            Some(b'>' | b'/') => {}
            Some(next) if next.is_ascii_whitespace() => {}
            _ => continue,
        }
        let Some(open_end_relative) = lower[name_end..].find('>') else { break; };
        let open_end = name_end + open_end_relative;
        if bytes[open_end - 1] == b'/' { continue; } // propriété vide : <digiKam:TagsList/>
        let closing = format!("</{}{}", &lower[prefix_start..colon], needle);
        let Some(close_relative) = lower[open_end + 1..].find(&closing) else { continue; };
        let body = &xml[open_end + 1..open_end + 1 + close_relative];
        let mut items = Vec::new();
        let mut rest = body;
        while let Some(li) = rest.find("<rdf:li") {
            let Some(tag_end) = rest[li..].find('>') else { break; };
            let item_start = li + tag_end + 1;
            let Some(item_end) = rest[item_start..].find("</rdf:li>") else { break; };
            let item = xml_unescape(rest[item_start..item_start + item_end].trim());
            if !item.is_empty() { items.push(item); }
            rest = &rest[item_start + item_end + "</rdf:li>".len()..];
        }
        if !items.is_empty() { return items; }
    }
    Vec::new()
}

/// Chemins hiérarchiques d'une propriété XMP : chaque entrée (« A/B/C » ou « A|B|C ») devient la liste de ses niveaux.
/// Les entrées vides ou en double (casse ignorée) et les étiquettes internes de digiKam sont écartées.
fn hierarchy_paths(items: Vec<String>, separator: char) -> Vec<Vec<String>> {
    let mut paths: Vec<Vec<String>> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        let segments: Vec<String> = item.split(separator).map(|segment| segment.trim().to_string()).filter(|segment| !segment.is_empty()).collect();
        if segments.is_empty() { continue; }
        if segments[0].to_lowercase().starts_with("_digikam_internal_tags_") { continue; }
        let key = segments.join("\u{1}").to_lowercase();
        if seen.contains(&key) { continue; }
        seen.push(key);
        paths.push(segments);
    }
    paths
}

/// Schémas de mots-clés hiérarchiques en liste XMP : (propriété XMP, séparateur des niveaux). Dans l'ordre de `HIERARCHY_IDS` ;
/// le dernier identifiant (`ACDSee`) n'est pas une liste, voir `acdsee_category_paths`.
const HIERARCHY_SCHEMAS: [(&str, char); 4] = [("TagsList", '/'), ("hierarchicalSubject", '|'), ("CatalogSets", '|'), ("LastKeywordXMP", '/')];
/// Identifiants des schémas côté interface : digiKam (`digiKam:TagsList`), Lightroom (`lr:hierarchicalSubject`), Media Pro (`mediapro:CatalogSets`),
/// Microsoft Photo (`MicrosoftPhoto:LastKeywordXMP`), `ACDSee` (`acdsee:categories`).
const HIERARCHY_IDS: [&str; 5] = ["digikam", "lightroom", "mediapro", "microsoft", "acdsee"];
/// Ordre de priorité à la lecture : indices dans `HIERARCHY_IDS`, du plus au moins prioritaire. Réglable par l'utilisateur (Paramètres, onglet
/// Métadonnées) ; digiKam en premier tant que l'interface n'a rien envoyé.
static HIERARCHY_PRIORITY: std::sync::RwLock<[usize; 5]> = std::sync::RwLock::new([0, 1, 2, 3, 4]);

/// Mots-clés hiérarchiques d'un paquet XMP : le premier schéma qui contient des données, dans l'ordre de priorité réglé (par défaut digiKam,
/// puis Lightroom, Media Pro, Microsoft Photo, `ACDSee`), l'emporte ; les autres sont ignorés.
/// Chaque entrée est un mot-clé actif : seul son dernier niveau l'est (les ancêtres ne le sont que s'ils ont leur propre entrée).
fn parse_hierarchical_keywords(xml: &str) -> Vec<Vec<String>> {
    let priority = *HIERARCHY_PRIORITY.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    for index in priority {
        let paths = match HIERARCHY_SCHEMAS.get(index) {
            Some((local_name, separator)) => hierarchy_paths(xmp_list_items(xml, local_name), *separator),
            None => acdsee_category_paths(xml),
        };
        if !paths.is_empty() { return paths; }
    }
    Vec::new()
}

/// Décode les entités XML (`&lt;`, `&amp;`, `&#39;`…) en une seule passe : `&amp;lt;` donne `&lt;`, jamais `<`.
pub(crate) fn decode_xml_entities(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        let entity_end = rest[start..].find(';').filter(|end| *end <= 10).map(|end| start + end);
        let decoded = entity_end.and_then(|end| match &rest[start + 1..end] {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            code if code.starts_with("#x") => u32::from_str_radix(&code[2..], 16).ok().and_then(char::from_u32),
            code if code.starts_with('#') => code[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        });
        if let (Some(character), Some(end)) = (decoded, entity_end) { output.push(character); rest = &rest[end + 1..]; } else { output.push('&'); rest = &rest[start + 1..]; }
    }
    output.push_str(rest);
    output
}

/// Catégories `ACDSee` : la propriété `acdsee:categories` contient, en texte, un arbre XML (échappé dans le paquet) :
/// `<Categories><Category Assigned="0">Lieux<Category Assigned="1">Paris</Category></Category></Categories>`.
/// Le nom d'une catégorie est le texte qui précède ses sous-catégories ; `Assigned="1"` marque un mot-clé actif (même modèle que l'arbre
/// de l'application : les niveaux intermédiaires ne sont actifs que s'ils sont eux-mêmes attribués). Renvoie un chemin par catégorie attribuée.
fn acdsee_category_paths(xml: &str) -> Vec<Vec<String>> {
    let Some(value) = xmp_value(xml, &["acdsee:categories"]) else { return Vec::new(); };
    let tree = decode_xml_entities(&value);
    // Pile des catégories ouvertes : (nom, attribuée, nom terminé).
    let mut stack: Vec<(String, bool, bool)> = Vec::new();
    let mut paths: Vec<Vec<String>> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut rest = tree.as_str();
    loop {
        let (text, tag_start) = match rest.find('<') {
            Some(position) => (&rest[..position], Some(position)),
            None => (rest, None),
        };
        if let Some(top) = stack.last_mut() {
            if !top.2 { top.0.push_str(text); }
        }
        let Some(tag_start) = tag_start else { break; };
        // Une balise termine le nom de la catégorie ouverte : son chemin est enregistré si elle est attribuée.
        if stack.last().is_some_and(|top| !top.2) {
            let top = stack.last_mut().expect("pile non vide");
            top.0 = decode_xml_entities(top.0.trim());
            top.2 = true;
            if top.1 && stack.iter().all(|(name, _, _)| !name.is_empty()) {
                let segments: Vec<String> = stack.iter().map(|(name, _, _)| name.clone()).collect();
                let key = segments.join("\u{1}").to_lowercase();
                if !seen.contains(&key) {
                    seen.push(key);
                    paths.push(segments);
                }
            }
        }
        let Some(tag_end) = rest[tag_start..].find('>').map(|end| tag_start + end) else { break; };
        let tag = &rest[tag_start + 1..tag_end];
        rest = &rest[tag_end + 1..];
        if let Some(closing) = tag.strip_prefix('/') {
            if closing.trim().eq_ignore_ascii_case("Category") { stack.pop(); }
            continue;
        }
        let name_end = tag.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag.len());
        if !tag[..name_end].eq_ignore_ascii_case("Category") || tag.ends_with('/') { continue; }
        let assigned = xml_attributes(&tag[name_end..]).iter().any(|(key, value)| key.eq_ignore_ascii_case("Assigned") && value.trim() == "1");
        stack.push((String::new(), assigned, false));
    }
    paths
}

/// Valeur de `acdsee:categories` (arbre XML en texte, voir `acdsee_category_paths`) pour les mots-clés actifs `paths` : chemins fusionnés en un seul
/// arbre (noms comparés sans la casse, dans l'ordre d'apparition), `Assigned="1"` sur chaque mot-clé actif, `0` sur les niveaux qui ne le sont pas.
pub(crate) fn acdsee_categories_value(paths: &[Vec<String>]) -> String {
    struct Node { name: String, assigned: bool, children: Vec<usize> }
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    for segments in paths {
        let mut parent: Option<usize> = None;
        for segment in segments {
            let siblings = match parent { Some(index) => &nodes[index].children, None => &roots };
            let existing = siblings.iter().copied().find(|&index| nodes[index].name.to_lowercase() == segment.to_lowercase());
            let index = existing.unwrap_or_else(|| {
                nodes.push(Node { name: segment.clone(), assigned: false, children: Vec::new() });
                let index = nodes.len() - 1;
                match parent { Some(parent) => nodes[parent].children.push(index), None => roots.push(index) }
                index
            });
            parent = Some(index);
        }
        if let Some(index) = parent { nodes[index].assigned = true; }
    }
    fn write_node(nodes: &[Node], index: usize, output: &mut String) {
        let node = &nodes[index];
        output.push_str(&format!("<Category Assigned=\"{}\">{}", u8::from(node.assigned), xml_escape_text(&node.name).replace('"', "&quot;")));
        for child in &node.children { write_node(nodes, *child, output); }
        output.push_str("</Category>");
    }
    let mut output = String::from("<Categories>");
    for root in roots { write_node(&nodes, root, &mut output); }
    output.push_str("</Categories>");
    output
}

/// Ajoute aux mots-clés à plat (`meta.keywords`) le nom des mots-clés hiérarchiques actifs, pour que le filtre et le panneau Info
/// les voient même quand le fichier n'a que le schéma hiérarchique.
fn add_hierarchical_leaves(meta: &mut ExifMetadata) {
    if meta.keyword_paths.is_empty() { return; }
    let mut words: Vec<String> = meta.keywords.split(", ").filter(|word| !word.is_empty()).map(str::to_string).collect();
    for segments in &meta.keyword_paths {
        if let Some(leaf) = segments.last() {
            if !words.contains(leaf) { words.push(leaf.clone()); }
        }
    }
    meta.keywords = words.join(", ");
}

/// Decodes XML entities from an XMP value. Delegates to `decode_xml_entities` so numeric references such as `&#39;`
/// (how `ExifTool` writes an apostrophe) are decoded too, otherwise the read-back check sees `yin&#39;s` instead of `yin's`.
fn xml_unescape(text: &str) -> String {
    decode_xml_entities(text)
}

/// Lit les dimensions réelles dans l'en-tête du fichier (JPEG : marqueur SOF, PNG : IHDR).
/// Sert de secours quand les tags EXIF PixelXDimension/PixelYDimension sont absents.
fn read_image_dimensions(path: &Path) -> Option<(i32, i32)> {
    if crate::heif::is_heif_path(path) { return crate::heif::read_dimensions(path); }
    let mut data = Vec::new();
    fs::File::open(path).ok()?.take(4 * 1024 * 1024).read_to_end(&mut data).ok()?;
    if data.len() >= 24 && data[0..8] == [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] {
        let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]) as i32;
        let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]) as i32;
        return Some((width, height)).filter(|&(w, h)| w > 0 && h > 0);
    }
    // Premier segment SOF (hors DHT, JPG et DAC) : précision (1 octet), hauteur puis largeur.
    let sof = jpeg_segments(&data).find(|segment| (0xc0..=0xcf).contains(&segment.marker) && ![0xc4, 0xc8, 0xcc].contains(&segment.marker))?;
    let content = sof.content(&data);
    if content.len() < 5 { return None; }
    let height = i32::from(u16::from_be_bytes([content[1], content[2]]));
    let width = i32::from(u16::from_be_bytes([content[3], content[4]]));
    Some((width, height)).filter(|&(w, h)| w > 0 && h > 0)
}

/// Normalizes a UTC offset string (`"Z"`, `"+02:00"`, `"-0500"`) into `"+HH:MM"` / `"-HH:MM"`.
pub(crate) fn normalize_offset(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'' || c == '\0');
    if trimmed.is_empty() { return None; }
    if trimmed.eq_ignore_ascii_case("z") { return Some("+00:00".to_string()); }
    let mut chars = trimmed.chars();
    let sign = chars.next().filter(|c| *c == '+' || *c == '-')?;
    let rest: String = chars.collect();
    let (hh_str, mm_str) = if let Some((h, m)) = rest.split_once(':') {
        if h.len() != 2 || m.len() != 2 { return None; }
        (h, m)
    } else if rest.len() == 4 {
        rest.split_at(2)
    } else {
        return None;
    };
    if !hh_str.bytes().all(|b| b.is_ascii_digit()) || !mm_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hh: u8 = hh_str.parse().ok()?;
    let mm: u8 = mm_str.parse().ok()?;
    if hh > 14 || mm > 59 || (hh == 14 && mm > 0) {
        return None;
    }
    let final_sign = if hh == 0 && mm == 0 { '+' } else { sign };
    Some(format!("{final_sign}{hh:02}:{mm:02}"))
}

/// Parses an EXIF, ISO 8601, or date-only string into `("YYYY-MM-DD HH:MM:SS", Option<"+HH:MM">)`.
pub(crate) fn parse_metadata_date(raw: &str) -> Option<(String, Option<String>)> {
    let s = raw.trim().trim_matches(|c| c == '\0' || c == '"' || c == '\'').trim();
    if s.len() < 10 { return None; }
    let bytes = s.as_bytes();
    if !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !matches!(bytes[4], b':' | b'-')
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !matches!(bytes[7], b':' | b'-')
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: i32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    if year < 1000 || chrono::NaiveDate::from_ymd_opt(year, month, day).is_none() {
        return None;
    }
    let rest = s[10..].trim_start();
    if rest.is_empty() {
        return Some((format!("{year:04}-{month:02}-{day:02} 00:00:00"), None));
    }
    let after_sep = rest.strip_prefix('T').or_else(|| rest.strip_prefix('t')).unwrap_or(rest).trim_start();
    if after_sep.len() < 5 {
        return Some((format!("{year:04}-{month:02}-{day:02} 00:00:00"), None));
    }
    let tbytes = after_sep.as_bytes();
    if !tbytes[0..2].iter().all(u8::is_ascii_digit) || tbytes[2] != b':' || !tbytes[3..5].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let hour: u32 = after_sep[0..2].parse().ok()?;
    let minute: u32 = after_sep[3..5].parse().ok()?;
    let mut pos = 5;
    let second: u32 = if after_sep.get(5..8).is_some_and(|sec| sec.starts_with(':') && sec.as_bytes()[1].is_ascii_digit() && sec.as_bytes()[2].is_ascii_digit()) {
        pos = 8;
        after_sep[6..8].parse().ok()?
    } else {
        0
    };
    if chrono::NaiveTime::from_hms_opt(hour, minute, second).is_none() {
        return None;
    }
    let mut tail = after_sep[pos..].trim_start();
    if let Some(after_dot) = tail.strip_prefix('.').or_else(|| tail.strip_prefix(',')) {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        tail = after_dot[frac_len..].trim_start();
    }
    let offset = if tail.is_empty() { None } else { normalize_offset(tail) };
    Some((format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"), offset))
}

/// Parses IPTC DateCreated (`YYYYMMDD` or `YYYY:MM:DD`) and optional TimeCreated (`HHMMSS[±HHMM]`).
fn parse_iptc_date(date_raw: &str, time_raw: Option<&str>) -> Option<(String, Option<String>)> {
    let d = date_raw.trim();
    let (year, month, day) = if d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()) {
        (d[0..4].parse::<i32>().ok()?, d[4..6].parse::<u32>().ok()?, d[6..8].parse::<u32>().ok()?)
    } else if let Some((base, _)) = parse_metadata_date(d) {
        return Some((base, None));
    } else {
        return None;
    };
    if year < 1000 || chrono::NaiveDate::from_ymd_opt(year, month, day).is_none() {
        return None;
    }
    let (hour, minute, second, offset) = if let Some(t) = time_raw.map(str::trim).filter(|t| !t.is_empty()) {
        if t.len() >= 6 && t[0..6].bytes().all(|b| b.is_ascii_digit()) {
            let h: u32 = t[0..2].parse().ok()?;
            let m: u32 = t[2..4].parse().ok()?;
            let s: u32 = t[4..6].parse().ok()?;
            (h, m, s, normalize_offset(&t[6..]))
        } else if t.len() >= 8 && t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':' {
            let h: u32 = t[0..2].parse().ok()?;
            let m: u32 = t[3..5].parse().ok()?;
            let s: u32 = t[6..8].parse().ok()?;
            (h, m, s, normalize_offset(&t[8..]))
        } else {
            (0, 0, 0, None)
        }
    } else {
        (0, 0, 0, None)
    };
    if chrono::NaiveTime::from_hms_opt(hour, minute, second).is_none() {
        return None;
    }
    Some((format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"), offset))
}

/// Reads an ASCII EXIF tag cleanly (stripping NULs, quotes, and surrounding spaces).
pub(crate) fn read_exif_ascii(exif: &exif::Exif, tag: Tag) -> Option<String> {
    let field = exif.get_field(tag, In::PRIMARY)?;
    let raw = match &field.value {
        Value::Ascii(parts) => parts.iter().map(|part| text_from_bytes(part)).collect::<Vec<_>>().join(" "),
        _ => field.display_value().with_unit(exif).to_string(),
    };
    let cleaned = raw.replace('\0', "");
    let trimmed = cleaned.trim().trim_matches('"').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Reads the XMP shooting date and optional UTC offset from a video's sidecar, if present.
pub(crate) fn read_video_xmp_date(path: &Path) -> Option<(String, Option<String>)> {
    let text = read_sidecar(path)?;
    let parsed = parse_xmp_sources(None, Some(text));
    let priority = *lock_read(&DATE_PRIORITY);
    priority.iter().filter(|&&index| index < 3).find_map(|&index| parsed.dates[index].clone())
}

/// Video shooting date: sidecar XMP date in `DATE_PRIORITY` order if present,
/// otherwise the file's modification time (as photo tools do when no shooting date is stored).
fn video_date_taken(path: &Path) -> (String, Option<String>) {
    if let Some(xmp_date) = read_video_xmp_date(path) {
        return xmp_date;
    }
    let fallback = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(|time| chrono::DateTime::<chrono::Local>::from(time).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default();
    (fallback, None)
}

/// Remplit les champs XMP de `meta` (sources XMP de la note, de la couleur, du titre et de la description ; mots-clés).
fn apply_parsed_xmp(meta: &mut ExifMetadata, parsed: ParsedXmp) {
    meta.rating_sources[..3].copy_from_slice(&parsed.ratings);
    meta.color_sources = parsed.colors;
    meta.pick_sources = parsed.picks;
    meta.keywords = parsed.keywords;
    meta.keyword_paths = parsed.keyword_paths;
    meta.text_sources.title[..2].clone_from_slice(&parsed.titles);
    meta.text_sources.description[..4].clone_from_slice(&parsed.descriptions);
    meta.gps_sources[1] = parsed.gps;
    meta.flash = parsed.flash;
    meta.faces.regions = parsed.face_regions;
    meta.rights_sources.author[..2].clone_from_slice(&parsed.rights.author[..2]);
    meta.rights_sources.copyright[..2].clone_from_slice(&parsed.rights.copyright[..2]);
    meta.rights_sources.credit[0].clone_from(&parsed.rights.credit[0]);
    meta.rights_sources.usage_terms = parsed.rights.usage_terms;
    meta.rights_sources.author_email[0] = parsed.contact.as_ref().map(|contact| contact.email.clone()).filter(|email| !email.is_empty());
    meta.contact = parsed.contact.unwrap_or_default();
    meta.date_sources[..3].clone_from_slice(&parsed.dates);
    meta.lens_sources[..2].clone_from_slice(&parsed.lenses);
    meta.camera_make_sources[0] = parsed.camera_make;
    meta.camera_model_sources[0] = parsed.camera_model;
    meta.focal_sources[0] = parsed.focal_length;
}

/// Note, couleur, fanion, titre, description et coordonnées GPS retenus : la première source présente dans l'ordre de priorité réglé.
fn resolve_values(meta: &mut ExifMetadata) {
    let rating_priority = *lock_read(&RATING_PRIORITY);
    let color_priority = *lock_read(&COLOR_PRIORITY);
    let pick_priority = *lock_read(&PICK_PRIORITY);
    let title_priority = *lock_read(&TITLE_PRIORITY);
    let description_priority = *lock_read(&DESCRIPTION_PRIORITY);
    meta.rating = rating_priority.iter().find_map(|index| meta.rating_sources[*index]).unwrap_or(0);
    meta.color_flag = color_priority.iter().find_map(|index| meta.color_sources[*index]).unwrap_or("none").to_string();
    meta.pick_flag = pick_priority.iter().find_map(|index| meta.pick_sources[*index]).unwrap_or("none").to_string();
    meta.title = resolve_text(&meta.text_sources.title, &title_priority);
    meta.caption = resolve_text(&meta.text_sources.description, &description_priority);
    let gps_priority = *lock_read(&GPS_PRIORITY);
    meta.gps = gps_priority.iter().find_map(|index| meta.gps_sources[*index]);
    let date_priority = *lock_read(&DATE_PRIORITY);
    if let Some((dt, offset)) = date_priority.iter().find_map(|index| meta.date_sources[*index].clone()) {
        meta.date_taken = dt;
        meta.date_offset = offset;
    } else {
        meta.date_taken.clear();
        meta.date_offset = None;
    }
    meta.rights = Rights {
        author: resolve_text(&meta.rights_sources.author, &lock_read(&AUTHOR_PRIORITY)),
        copyright: resolve_text(&meta.rights_sources.copyright, &lock_read(&COPYRIGHT_PRIORITY)),
        credit: resolve_text(&meta.rights_sources.credit, &lock_read(&CREDIT_PRIORITY)),
        usage_terms: resolve_text(&meta.rights_sources.usage_terms, &lock_read(&USAGE_TERMS_PRIORITY)),
        author_email: resolve_text(&meta.rights_sources.author_email, &lock_read(&AUTHOR_EMAIL_PRIORITY)),
    };
    let lens_priority = *lock_read(&LENS_PRIORITY);
    meta.lens_model = resolve_text(&meta.lens_sources, &lens_priority);
    let camera_priority = *lock_read(&CAMERA_PRIORITY);
    meta.manufacturer = resolve_text(&meta.camera_make_sources, &camera_priority);
    meta.camera_model = resolve_text(&meta.camera_model_sources, &camera_priority);
    let focal_priority = *lock_read(&FOCAL_PRIORITY);
    meta.focal_length = resolve_text(&meta.focal_sources, &focal_priority);
}

fn lock_read<T>(lock: &std::sync::RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Métadonnées d'une vidéo : note, couleur et mots-clés du sidecar XMP (`video.mp4.xmp` ou `video.xmp`) et date. Le fichier vidéo lui-même
/// n'est pas lu : ni EXIF, ni IPTC, ni dimensions (l'interface apprend le ratio depuis la miniature).
fn read_video_metadata(path: &Path) -> ExifMetadata {
    let mut meta = ExifMetadata::default();
    apply_parsed_xmp(&mut meta, parse_xmp_sources(None, read_sidecar(path)));
    add_hierarchical_leaves(&mut meta);
    resolve_values(&mut meta);
    let (date_taken, date_offset) = video_date_taken(path);
    meta.date_taken = date_taken;
    meta.date_offset = date_offset;
    meta.faces.regions = None; // vidéos exclues de la gestion des visages
    meta
}

/// Remplace `slot` par `value` quand celle-ci existe (une source qui ne connaît pas la valeur ne doit pas effacer celle d'une autre).
fn keep<T>(slot: &mut Option<T>, value: Option<T>) {
    if value.is_some() { *slot = value; }
}

pub fn read_exif(path: &Path) -> ExifMetadata {
    read_exif_with(path, true)
}

pub(crate) fn read_exif_without_sidecar(path: &Path) -> ExifMetadata {
    read_exif_with(path, false)
}

fn read_exif_with(path: &Path, include_sidecar: bool) -> ExifMetadata {
    read_exif_with_mode(path, include_sidecar, crate::exiftool::sidecar_only())
}

pub(crate) fn read_exif_with_mode(path: &Path, include_sidecar: bool, sidecar_only: bool) -> ExifMetadata {
    if crate::video::is_video_path(path) {
        return if include_sidecar { read_video_metadata(path) } else { ExifMetadata::default() };
    }
    let mut meta = ExifMetadata::default();
    let sidecar = include_sidecar.then(|| read_sidecar(path)).flatten();
    let sidecar_authoritative = sidecar_only && sidecar.is_some();
    let (embedded_xmp, jpeg) = if sidecar_authoritative || crate::heif::is_heif_path(path) {
        (if sidecar_authoritative { None } else { crate::heif::read_xmp(path) }, JpegFields::default())
    } else {
        let mut jpeg = scan_jpeg_headers(path, false);
        (jpeg.xmp.take(), jpeg)
    };
    let parsed = parse_xmp_sources(embedded_xmp, sidecar);
    let xmp_orientation = parsed.orientation;
    apply_parsed_xmp(&mut meta, parsed);
    let mut exif_orientation: Option<u32> = None;
    if !sidecar_authoritative {
        let mut keywords: Vec<String> = meta.keywords.split(", ").filter(|s| !s.is_empty()).map(str::to_string).collect();
        for word in jpeg.keywords { if !keywords.contains(&word) { keywords.push(word); } }
        meta.keywords = keywords.join(", ");
        meta.text_sources.title[2] = jpeg.object_name;
        meta.text_sources.description[4] = jpeg.comment;
        meta.text_sources.description[8] = jpeg.caption;
        let iptc_authors: Vec<String> = jpeg.by_lines.iter().flat_map(|name| split_authors(name)).collect();
        meta.rights_sources.author[2] = (!iptc_authors.is_empty()).then(|| iptc_authors.join("; "));
        meta.rights_sources.copyright[2] = jpeg.copyright;
        meta.rights_sources.credit[1] = jpeg.credit;
        meta.date_sources[5] = jpeg.date_created.as_deref().and_then(|d| parse_iptc_date(d, jpeg.time_created.as_deref()));
    }
    let mut xp_keywords: Vec<String> = Vec::new();
    // Une ou plusieurs sources EXIF (CR3 : boîtes CMT, RAF : JPEG intégré, voir read_exif_sources) ; les valeurs absentes d'une source n'effacent pas celles d'une autre.
    for exif in crate::thumbnails::read_exif_sources(path) {
        if !sidecar_authoritative {
            // XPKeywords (EXIF, mots-clés de l'Explorateur Windows) : texte UTF-16 terminé par un zéro, mots séparés par « ; ».
            if let Some(text) = exif.get_field(Tag(Context::Tiff, 0x9c9e), In::PRIMARY).and_then(exif_xp_text) {
                xp_keywords = text.split(';').map(|word| word.trim().to_string()).filter(|word| !word.is_empty()).collect();
            }
            // Note EXIF de Windows : Rating (étoiles) et RatingPercent.
            keep(&mut meta.rating_sources[3], exif.get_field(Tag(Context::Tiff, 0x4746), In::PRIMARY).and_then(|field| field.value.get_uint(0)).map(|rating| (rating as i32).clamp(0, 5)));
            keep(&mut meta.rating_sources[4], exif.get_field(Tag(Context::Tiff, 0x4749), In::PRIMARY).and_then(|field| field.value.get_uint(0)).map(|percent| stars_from_percent(percent as i32)));
            // Titre et description EXIF : XPTitle, ImageDescription, UserComment, XPComment.
            keep(&mut meta.text_sources.title[3], exif.get_field(Tag(Context::Tiff, 0x9c9b), In::PRIMARY).and_then(exif_xp_text).and_then(|text| clean_title(&text)));
            if let Some(field) = exif.get_field(Tag::ImageDescription, In::PRIMARY) {
                if let Value::Ascii(ref parts) = field.value {
                    let bytes: Vec<u8> = parts.iter().flatten().copied().collect();
                    meta.text_sources.description[5] = clean_exif_description(&text_from_bytes(&bytes));
                }
            }
            keep(&mut meta.text_sources.description[6], exif.get_field(Tag::UserComment, In::PRIMARY).and_then(|field| exif_user_comment(field, exif.little_endian())));
            keep(&mut meta.text_sources.description[7], exif.get_field(Tag(Context::Tiff, 0x9c9c), In::PRIMARY).and_then(exif_xp_text).and_then(|text| clean_text(&text)));
            // Auteur (EXIF Artist) et copyright (EXIF Copyright, photographe et éditeur éventuels séparés par « - »).
            if let Some(Value::Ascii(parts)) = exif.get_field(Tag::Artist, In::PRIMARY).map(|field| &field.value) {
                let text = parts.iter().map(|part| text_from_bytes(part)).collect::<Vec<_>>().join(" ");
                let authors = split_authors(&text).join("; ");
                keep(&mut meta.rights_sources.author[3], (!authors.is_empty()).then_some(authors));
            }
            if let Some(Value::Ascii(parts)) = exif.get_field(Tag::Copyright, In::PRIMARY).map(|field| &field.value) {
                let text = parts.iter().map(|part| text_from_bytes(part)).filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(" - ");
                keep(&mut meta.rights_sources.copyright[3], clean_title(&text));
            }
        }
        if let Some(raw) = read_exif_ascii(&exif, Tag::DateTimeOriginal) {
            if let Some((dt, embedded_off)) = parse_metadata_date(&raw) {
                let offset = read_exif_ascii(&exif, Tag(Context::Exif, 0x9011))
                    .and_then(|o| normalize_offset(&o))
                    .or(embedded_off);
                keep(&mut meta.date_sources[3], Some((dt, offset)));
            }
        }
        if let Some(raw) = read_exif_ascii(&exif, Tag::DateTimeDigitized) {
            if let Some((dt, embedded_off)) = parse_metadata_date(&raw) {
                let offset = read_exif_ascii(&exif, Tag(Context::Exif, 0x9012))
                    .and_then(|o| normalize_offset(&o))
                    .or(embedded_off);
                keep(&mut meta.date_sources[4], Some((dt, offset)));
            }
        }
        if let Some(field) = exif.get_field(Tag::FNumber, In::PRIMARY) {
            let value = field.display_value().to_string();
            meta.aperture = format!("f/{}", value.trim().trim_start_matches("f/"));
        }
        if let Some(field) = exif.get_field(Tag::ExposureTime, In::PRIMARY) {
            let value = field.display_value().to_string();
            meta.shutter_speed = format!("{} s", value.trim().trim_end_matches('s').trim_end());
        }
        if let Some(field) = exif.get_field(Tag::PhotographicSensitivity, In::PRIMARY) {
            if let Value::Short(ref v) = field.value {
                if !v.is_empty() { meta.iso = i32::from(v[0]); }
            }
        }
        if let Some(field) = exif.get_field(Tag::FocalLength, In::PRIMARY) {
            let mm = match &field.value {
                Value::Rational(parts) => parts.first().filter(|r| r.denom != 0).map(exif::Rational::to_f64),
                _ => None,
            }
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 100_000.0)
            .or_else(|| parse_focal_mm(&field.display_value().with_unit(&exif).to_string()));
            keep(&mut meta.focal_sources[1], mm.map(format_focal_mm));
        }
        keep(&mut meta.camera_make_sources[1], read_exif_ascii(&exif, Tag::Make).and_then(|v| clean_title(&v)));
        keep(&mut meta.camera_model_sources[1], read_exif_ascii(&exif, Tag::Model).and_then(|v| clean_title(&v)));
        keep(&mut meta.lens_sources[2], read_exif_ascii(&exif, Tag::LensModel).and_then(|v| clean_title(&v)));
        if let Some(field) = exif.get_field(Tag::PixelXDimension, In::PRIMARY) {
            if let Some(value) = field.value.get_uint(0) { meta.width = value as i32; }
        }
        if let Some(field) = exif.get_field(Tag::PixelYDimension, In::PRIMARY) {
            if let Some(value) = field.value.get_uint(0) { meta.height = value as i32; }
        }
        // EXIF orientation: the first source that has it, as thumbnails::read_orientation (resolved with the XMP one below).
        if exif_orientation.is_none() {
            exif_orientation = exif.get_field(Tag::Orientation, In::PRIMARY).and_then(|field| field.value.get_uint(0)).filter(|value| (1..=8).contains(value));
        }
        keep(&mut meta.gps_sources[0], exif_gps(&exif));
        // Le tag EXIF fait foi sur le XMP quand il est présent.
        if let Some(flash) = exif.get_field(Tag::Flash, In::PRIMARY).and_then(|field| field.value.get_uint(0)).map(flash_fired) {
            meta.flash = Some(flash);
        }
    }
    // XPKeywords : ajoutés aux mots-clés à plat, sans doublon ; puis noms des mots-clés hiérarchiques actifs.
    if !xp_keywords.is_empty() {
        let mut merged: Vec<String> = meta.keywords.split(", ").filter(|word| !word.is_empty()).map(str::to_string).collect();
        for word in xp_keywords { if !merged.contains(&word) { merged.push(word); } }
        meta.keywords = merged.join(", ");
    }
    add_hierarchical_leaves(&mut meta);
    resolve_values(&mut meta);
    if sidecar_authoritative {
        meta.gps = meta.gps_sources[1].or(meta.gps_sources[0]);
        let date_priority = *lock_read(&DATE_PRIORITY);
        let xmp_date = date_priority.iter().filter(|&&i| i < 3).find_map(|&i| meta.date_sources[i].clone());
        let mut resolved = xmp_date.or_else(|| date_priority.iter().filter(|&&i| i >= 3).find_map(|&i| meta.date_sources[i].clone()));
        if resolved.is_none() {
            if let Some(embedded) = read_embedded_xmp(path) {
                let emb_dates = parse_xmp_sources(Some(embedded), None).dates;
                resolved = date_priority.iter().filter(|&&i| i < 3).find_map(|&i| emb_dates[i].clone());
            }
        }
        if let Some((dt, offset)) = resolved {
            meta.date_taken = dt;
            meta.date_offset = offset;
        }
        let lens_priority = *lock_read(&LENS_PRIORITY);
        let xmp_lens = lens_priority.iter().filter(|&&i| i < 2).find_map(|&i| meta.lens_sources[i].clone());
        meta.lens_model = xmp_lens.or_else(|| meta.lens_sources[2].clone()).unwrap_or_default();
        meta.manufacturer = meta.camera_make_sources[0].clone().or_else(|| meta.camera_make_sources[1].clone()).unwrap_or_default();
        meta.camera_model = meta.camera_model_sources[0].clone().or_else(|| meta.camera_model_sources[1].clone()).unwrap_or_default();
        meta.focal_length = meta.focal_sources[0].clone().or_else(|| meta.focal_sources[1].clone()).unwrap_or_default();
    }
    // Orientation (EXIF tag or XMP tiff:Orientation, see orientation.rs): face areas are in the frame of the stored image and the interface
    // turns them with it; `view_fix` is what the interface adds on top of the webview, which only knows the EXIF tag.
    let orientation = crate::orientation::resolve_with(crate::orientation::kind_of(path), exif_orientation, xmp_orientation, sidecar_authoritative);
    meta.faces.orientation = orientation.stored;
    meta.faces.view_fix = orientation.view_fix;
    if crate::heif::is_heif_path(path) {
        // Dimensions affichées (rotation du conteneur appliquée) : celles de l'EXIF sont celles du capteur.
        if let Some((width, height)) = crate::heif::read_dimensions(path) {
            meta.width = width;
            meta.height = height;
        }
        // Le décodeur HEIC applique déjà la rotation du conteneur : l'orientation EXIF ne doit pas l'être une seconde fois (voir heif.rs).
        meta.faces.orientation = 1;
    }
    if meta.width <= 0 || meta.height <= 0 {
        if let Some((width, height)) = read_image_dimensions(path) {
            meta.width = width;
            meta.height = height;
        }
    }
    meta
}

pub(crate) const EMPTY_XMP_PACKET: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";

// Conversion des flags couleur standard vers digikam et photoshop (numériques)
pub(crate) fn color_to_urgency_and_digikam(flag: &str) -> Option<i32> {
    match normalize_color_flag(flag) {
        "red" => Some(1),
        "orange" => Some(2),
        "yellow" => Some(3),
        "green" => Some(4),
        "blue" => Some(5),
        "magenta" => Some(6),
        "grey" => Some(7),
        "black" => Some(8),
        "white" => Some(9),
        _ => None,
    }
}

/// Helper pour supprimer un attribut XMP existant (ex: photoshop:Urgency ou digikam:ColorLabel)
fn remove_xmp_attribute(xml: &str, name: &str) -> String {
    let mut updated = xml.to_string();
    let mut search_from = 0;
    while let Some(relative) = updated[search_from..].find(name) {
        let start = search_from + relative;
        let name_end = start + name.len();
        let bytes = updated.as_bytes();
        let mut pos = name_end;
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) { pos += 1; }
        if start > 0 && bytes[start - 1].is_ascii_whitespace() && bytes.get(pos) == Some(&b'=') {
            pos += 1;
            while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) { pos += 1; }
            if let Some(quote @ (b'"' | b'\'')) = bytes.get(pos).copied() {
                let value_start = pos + 1;
                if let Some(end_relative) = bytes[value_start..].iter().position(|b| *b == quote) {
                    let mut attribute_start = start;
                    while attribute_start > 0 && bytes[attribute_start - 1].is_ascii_whitespace() { attribute_start -= 1; }
                    updated.replace_range(attribute_start..=(value_start + end_relative), "");
                    search_from = attribute_start;
                    continue;
                }
            }
        }
        search_from = name_end;
    }
    updated
}

/// Marquage demandé : seules les valeurs fournies sont modifiées.
#[derive(Clone, Copy, Default)]
pub struct XmpEdit<'a> {
    /// `None` = note inchangée.
    pub rating: Option<i32>,
    /// `None` = label inchangé, `Some(None)` = label retiré, `Some(Some(v))` = label écrit.
    pub label: Option<Option<&'a str>>,
    /// `None` = fanion pick inchangé, sinon « none », « pending », « picked » ou « rejected » (voir `normalize_pick_flag`).
    pub pick: Option<&'static str>,
}

impl XmpEdit<'_> {
    /// Vrai si la modification écrit une valeur (et pas seulement un retrait) : seule elle justifie de créer un paquet XMP ou un sidecar.
    pub fn adds_values(&self) -> bool {
        self.rating.is_some_and(|rating| rating > 0)
            || self.label.is_some_and(|label| label.is_some())
            || self.pick.is_some_and(|pick| pick != "none")
    }
}

/// Valeurs écrites pour un fanion pick : (digiKam:PickLabel, xmpDM:pick, xmpDM:good). `good` est un booléen : sans fanion (ou « en attente »,
/// que seul digiKam connaît), il est retiré.
pub(crate) fn pick_values(pick: &str) -> (i32, i32, Option<&'static str>) {
    match pick {
        "picked" => (3, 1, Some("True")),
        "rejected" => (1, -1, Some("False")),
        "pending" => (2, 0, None),
        _ => (0, 0, None),
    }
}

/// Retire une propriété XMP exprimée en élément (`<nom>…</nom>` ou `<nom/>`) ; la forme attribut est traitée par `remove_xmp_attribute`.
fn remove_xmp_element(xml: &str, name: &str) -> String {
    let mut updated = xml.to_string();
    let opening = format!("<{name}");
    let closing = format!("</{name}>");
    let mut search_from = 0;
    while let Some(relative) = updated[search_from..].find(&opening) {
        let start = search_from + relative;
        let after = start + opening.len();
        if !updated.as_bytes().get(after).is_some_and(|b| *b == b'>' || *b == b'/' || b.is_ascii_whitespace()) { search_from = after; continue; }
        let Some(open_end) = xml_tag_end(&updated, start) else { break; };
        let end = if updated.as_bytes()[open_end - 1] == b'/' {
            open_end + 1
        } else {
            match updated[open_end + 1..].find(&closing) { Some(close) => open_end + 1 + close + closing.len(), None => break }
        };
        updated.replace_range(start..end, "");
        search_from = start;
    }
    updated
}

/// Retire d'un paquet XMP tous les marquages (note, couleur, fanions pick / rejet), quelle que soit la forme (attribut ou élément) :
/// utilisé par le redimensionnement quand l'utilisateur ne veut pas les conserver dans la copie.
pub(crate) fn strip_xmp_marks(xml: &str) -> String {
    const MARKS: [&str; 11] = [
        "xmp:Rating", "acdsee:rating", "MicrosoftPhoto:Rating", "xmp:Label", "photoshop:Urgency",
        "digiKam:ColorLabel", "digikam:ColorLabel", "digiKam:PickLabel", "digikam:PickLabel", "xmpDM:pick", "xmpDM:good",
    ];
    let mut updated = xml.to_string();
    for name in MARKS {
        updated = remove_xmp_attribute(&updated, name);
        updated = remove_xmp_element(&updated, name);
    }
    updated
}

/// Writes rating, color label and/or pick flag via `ExifTool` while the caller already holds `exiftool::path_lock`.
pub(crate) fn write_xmp_metadata_locked(
    image_path: &str,
    guard: &std::sync::MutexGuard<'static, ()>,
    edit: XmpEdit,
) -> std::io::Result<()> {
    crate::exiftool::write_marking_locked(Path::new(image_path), guard, edit)
}

fn xml_escape_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Retire tous les éléments XMP de nom local `local_name` (casse ignorée, préfixe quelconque, ou seulement `only_prefix` s'il est donné),
/// qu'ils soient écrits `<p:Nom>…</p:Nom>` ou `<p:Nom/>`.
fn remove_xmp_list_property(xml: &str, local_name: &str, only_prefix: Option<&str>) -> String {
    let needle = format!(":{}", local_name.to_ascii_lowercase());
    let mut updated = xml.to_string();
    let mut from = 0;
    loop {
        let lower = updated.to_ascii_lowercase();
        let Some(relative) = lower[from..].find(&needle) else { break; };
        let colon = from + relative;
        let name_end = colon + needle.len();
        let bytes = lower.as_bytes();
        let mut prefix_start = colon;
        while prefix_start > 0 && (bytes[prefix_start - 1].is_ascii_alphanumeric() || bytes[prefix_start - 1] == b'_' || bytes[prefix_start - 1] == b'-') { prefix_start -= 1; }
        let is_open_tag = prefix_start < colon && prefix_start > 0 && bytes[prefix_start - 1] == b'<';
        let ends_here = bytes.get(name_end) == Some(&b'>') || bytes.get(name_end) == Some(&b'/') || bytes.get(name_end).is_some_and(u8::is_ascii_whitespace);
        let prefix_ok = only_prefix.is_none_or(|wanted| &updated[prefix_start..colon] == wanted);
        if !(is_open_tag && ends_here && prefix_ok) { from = name_end; continue; }
        let Some(open_end) = xml_tag_end(&lower, prefix_start - 1) else { break; };
        let element_end = if bytes[open_end - 1] == b'/' {
            open_end + 1
        } else {
            let closing = format!("</{}{}", &lower[prefix_start..colon], needle);
            let Some(close_relative) = lower[open_end + 1..].find(&closing) else { from = name_end; continue; };
            let close_start = open_end + 1 + close_relative;
            let Some(close_end) = xml_tag_end(&lower, close_start) else { break; };
            close_end + 1
        };
        updated.replace_range(prefix_start - 1..element_end, "");
        from = prefix_start - 1;
    }
    updated
}

/// Insère `children` à la fin du premier `rdf:Description` (rouvert s'il est auto-fermant), en déclarant les namespaces manquants sur cet élément.
fn insert_description_children(xml: &str, children: &str, namespaces: &[(&str, &str)]) -> Option<String> {
    let description = xml.find("<rdf:Description")?;
    let tag_end = xml_tag_end(xml, description)?;
    let open_tag = &xml[description..=tag_end];
    let self_closing = open_tag.ends_with("/>");
    let rdf_tag = xml.find("<rdf:RDF").and_then(|start| xml_tag_end(xml, start).map(|end| &xml[start..=end])).unwrap_or("");
    let mut declarations = String::new();
    for (prefix, uri) in namespaces {
        let declaration = format!("xmlns:{prefix}=");
        if !open_tag.contains(&declaration) && !rdf_tag.contains(&declaration) {
            declarations.push_str(&format!(" xmlns:{prefix}=\"{uri}\""));
        }
    }
    let mut output = String::with_capacity(xml.len() + children.len() + declarations.len() + 32);
    if self_closing {
        output.push_str(&xml[..description]);
        output.push_str(xml[description..tag_end - 1].trim_end());
        output.push_str(&declarations);
        output.push('>');
        output.push_str(children);
        output.push_str("</rdf:Description>");
        output.push_str(&xml[tag_end + 1..]);
    } else {
        let close = matching_description_end(xml, tag_end + 1)?;
        output.push_str(&xml[..tag_end]);
        output.push_str(&declarations);
        output.push('>');
        output.push_str(&xml[tag_end + 1..close]);
        output.push_str(children);
        output.push_str(&xml[close..]);
    }
    Some(output)
}

/// Finds the closing `</rdf:Description>` matching an already-opened `<rdf:Description>`, skipping nested `<rdf:Description>` elements.
fn matching_description_end(xml: &str, after_open: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut cursor = after_open;
    while depth > 0 {
        let close_pos = cursor + xml[cursor..].find("</rdf:Description>")?;
        if let Some(open_rel) = xml[cursor..close_pos].find("<rdf:Description") {
            let open_pos = cursor + open_rel;
            let after = open_pos + "<rdf:Description".len();
            if xml.as_bytes().get(after).is_some_and(|b| *b == b'>' || *b == b'/' || b.is_ascii_whitespace()) {
                let nested_end = xml_tag_end(xml, open_pos)?;
                if xml.as_bytes()[nested_end - 1] != b'/' {
                    depth += 1;
                }
                cursor = nested_end + 1;
                continue;
            }
            cursor = after;
            continue;
        }
        depth -= 1;
        if depth == 0 {
            return Some(close_pos);
        }
        cursor = close_pos + "</rdf:Description>".len();
    }
    None
}

/// Modifications de métadonnées à écrire dans un fichier : un champ `None` est laissé tel quel. Titre ou description vide : retiré de toutes
/// ses sources.
#[derive(Default, Clone, Debug)]
pub struct MetadataUpdate {
    /// Mots-clés actifs, un chemin hiérarchique par mot-clé (ex. `["Lieux", "France", "Paris"]`).
    pub keywords: Option<Vec<Vec<String>>>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Zones de visage (lot 4) : remplacent les zones MWG et Microsoft du fichier ; liste vide = zones retirées.
    pub regions: Option<RegionsUpdate>,
    /// Coordonnées GPS (geolocation.rs) : `Some(None)` les efface, `Some(Some((latitude, longitude)))` les écrit (restauration).
    pub gps: Option<Option<(f64, f64)>>,
    /// Auteur (plusieurs auteurs séparés par « ; »), mention de copyright, crédit, conditions d'utilisation et e-mail de l'auteur : `None` = inchangé,
    /// chaîne vide = retiré de toutes les sources.
    pub author: Option<String>,
    pub copyright: Option<String>,
    pub credit: Option<String>,
    pub usage_terms: Option<String>,
    pub author_email: Option<String>,
    /// Shooting / digitization / modification date update (date_edit.rs).
    pub date: Option<DateEdit>,
    /// Lens model update (`None` = untouched, `Some("")` = remove).
    pub lens: Option<String>,
    /// Camera manufacturer (`None` = untouched, `Some("")` = remove).
    pub camera_make: Option<String>,
    /// Camera model (`None` = untouched, `Some("")` = remove).
    pub camera_model: Option<String>,
    /// Focal length in mm (`None` = untouched, `Some("")` = remove).
    pub focal_length: Option<String>,
}

/// Date/time metadata update applied via ExifTool (`date_edit.rs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateEdit {
    /// Target shooting date as `"YYYY-MM-DD HH:MM:SS"`, or `None` to erase date tags (Undo of originally undated files).
    pub date_taken: Option<String>,
    /// `None` = leave offset tags untouched; `Some(Some("+02:00"))` = write offset; `Some(None)` = remove offset tags.
    pub offset: Option<Option<String>>,
    /// Write digitization dates (`ExifIFD:CreateDate`, `XMP-xmp:CreateDate`, `XMP-exif:DateTimeDigitized`, `IPTC:DigitalCreationDate`/`Time`).
    pub write_digitized: bool,
    /// Write modification dates (`IFD0:ModifyDate`, `ExifIFD:OffsetTime`, `XMP-xmp:ModifyDate`).
    pub write_modify: bool,
    /// Optional per-field overrides used by Undo when restoring original digitized / modify dates that differed from `date_taken`.
    pub digitized_override: Option<Option<String>>,
    pub digitized_offset_override: Option<Option<String>>,
    pub modify_override: Option<Option<String>>,
    pub modify_offset_override: Option<Option<String>>,
}

/// Zone de visage à écrire : coin haut-gauche et taille normalisés, repère de l'image STOCKÉE (avant orientation EXIF), nom (None : sans nom).
#[derive(Clone, Debug)]
pub struct RegionWrite {
    pub name: Option<String>,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Zones de visage d'un fichier et dimensions de l'image stockée (`AppliedToDimensions` de MWG ; 0 : inconnues, non écrites).
#[derive(Clone, Debug)]
pub struct RegionsUpdate {
    pub regions: Vec<RegionWrite>,
    pub width: i64,
    pub height: i64,
}

impl MetadataUpdate {
    /// Titre à écrire, nettoyé (une ligne) ; chaîne vide pour le retirer.
    pub fn clean_title(&self) -> Option<String> {
        self.title.as_deref().map(|title| clean_title(title).unwrap_or_default())
    }

    /// Description à écrire, nettoyée ; chaîne vide pour la retirer.
    pub fn clean_description(&self) -> Option<String> {
        self.description.as_deref().map(|description| clean_text(description).unwrap_or_default())
    }

    /// Cleaned single-line lens model to write; empty string to remove.
    pub fn clean_lens(&self) -> Option<String> {
        self.lens.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    /// Cleaned single-line camera manufacturer to write; empty string to remove.
    pub fn clean_camera_make(&self) -> Option<String> {
        self.camera_make.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    /// Cleaned single-line camera model to write; empty string to remove.
    pub fn clean_camera_model(&self) -> Option<String> {
        self.camera_model.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    /// Cleaned focal length for `ExifTool` (`"50"`, `"24.5"`); empty string to remove.
    pub fn clean_focal_length(&self) -> Option<String> {
        self.focal_length.as_deref().map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                parse_focal_mm(trimmed).map(format_focal_exiftool).unwrap_or_default()
            }
        })
    }

    /// Vrai si l'écriture ajoute au moins une valeur (sinon elle ne fait que retirer : un sidecar absent n'est pas créé).
    pub fn adds_values(&self) -> bool {
        self.keywords.as_ref().is_some_and(|paths| !paths.is_empty())
            || self.clean_title().is_some_and(|title| !title.is_empty())
            || self.clean_description().is_some_and(|description| !description.is_empty())
            || self.regions.as_ref().is_some_and(|update| !update.regions.is_empty())
            || matches!(self.gps, Some(Some(_)))
            || self.adds_rights()
            || self.date.as_ref().is_some_and(|d| {
                d.date_taken.is_some()
                    || matches!(d.digitized_override, Some(Some(_)))
                    || matches!(d.modify_override, Some(Some(_)))
            })
            || self.clean_lens().is_some_and(|lens| !lens.is_empty())
            || self.clean_camera_make().is_some_and(|make| !make.is_empty())
            || self.clean_camera_model().is_some_and(|model| !model.is_empty())
            || self.clean_focal_length().is_some_and(|focal| !focal.is_empty())
    }

    /// Auteurs à écrire (séparés par « ; » dans la saisie), nettoyés ; liste vide pour les retirer.
    pub fn author_list(&self) -> Option<Vec<String>> {
        self.author.as_deref().map(split_authors)
    }

    /// Mention de copyright, crédit, conditions d'utilisation et e-mail : une seule ligne, espaces de début et de fin retirés ; chaîne vide pour retirer.
    pub fn clean_copyright(&self) -> Option<String> {
        self.copyright.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    pub fn clean_credit(&self) -> Option<String> {
        self.credit.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    pub fn clean_usage_terms(&self) -> Option<String> {
        self.usage_terms.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    pub fn clean_author_email(&self) -> Option<String> {
        self.author_email.as_deref().map(|text| clean_title(text).unwrap_or_default())
    }

    /// Vrai si l'écriture ajoute au moins une valeur d'auteur ou de droits (sinon elle ne fait que retirer).
    fn adds_rights(&self) -> bool {
        self.author_list().is_some_and(|authors| !authors.is_empty())
            || [self.clean_copyright(), self.clean_credit(), self.clean_usage_terms(), self.clean_author_email()]
                .iter()
                .any(|value| value.as_deref().is_some_and(|text| !text.is_empty()))
    }
}

/// Noms à plat des mots-clés (dernier niveau de chaque chemin), sans doublon (casse ignorée) : dc:subject, IPTC, `XPKeywords`.
pub(crate) fn keyword_leaves(paths: &[Vec<String>]) -> Vec<String> {
    let mut leaves: Vec<String> = Vec::new();
    for segments in paths {
        if let Some(leaf) = segments.last() {
            if !leaves.iter().any(|word| word.to_lowercase() == leaf.to_lowercase()) { leaves.push(leaf.clone()); }
        }
    }
    leaves
}

// ---------------------------------------------------------------------------
// Zones de visage (lot 4) : MWG Regions et Microsoft Photo RegionInfo, mêmes champs que l'écriture par ExifTool (exiftool.rs).
// ACDSee n'est pas écrit tant que le repère de ses coordonnées n'est pas confirmé (spec §6.1).
// ---------------------------------------------------------------------------

const MWG_REGIONS_NS: &str = "http://www.metadataworkinggroup.com/schemas/regions/";
const ST_AREA_NS: &str = "http://ns.adobe.com/xmp/sType/Area#";
const ST_DIM_NS: &str = "http://ns.adobe.com/xap/1.0/sType/Dimensions#";
const MP_NS: &str = "http://ns.microsoft.com/photo/1.2/";
const MP_REGION_INFO_NS: &str = "http://ns.microsoft.com/photo/1.2/t/RegionInfo#";
const MP_REGION_NS: &str = "http://ns.microsoft.com/photo/1.2/t/Region#";

/// Remplace les zones de visage du paquet XMP : les structures MWG (`<préfixe>:Regions`) et Microsoft (`<préfixe>:RegionInfo`) existantes sont
/// retirées, quel que soit leur préfixe, puis les nouvelles sont ajoutées (aucune si la liste est vide). Coordonnées à 6 décimales :
/// MWG = centre de la zone, Microsoft = coin haut-gauche.
pub(crate) fn update_xmp_regions(xml: &str, update: &RegionsUpdate) -> String {
    let mut updated = xml.to_string();
    if !updated.contains("rdf:Description") {
        if update.regions.is_empty() { return updated; }
        updated = EMPTY_XMP_PACKET.to_string();
    }
    for prefix in crate::faces::namespace_prefixes(&updated, MWG_REGIONS_NS) {
        updated = remove_xmp_list_property(&updated, "Regions", Some(&prefix));
    }
    for prefix in crate::faces::namespace_prefixes(&updated, MP_NS) {
        updated = remove_xmp_list_property(&updated, "RegionInfo", Some(&prefix));
    }
    if update.regions.is_empty() { return updated; }
    let number = |value: f64| format!("{:.6}", value.clamp(0.0, 1.0));
    let mut mwg = String::from("<mwg-rs:Regions rdf:parseType=\"Resource\">");
    if update.width > 0 && update.height > 0 {
        mwg.push_str(&format!(
            "<mwg-rs:AppliedToDimensions rdf:parseType=\"Resource\"><stDim:w>{}</stDim:w><stDim:h>{}</stDim:h><stDim:unit>pixel</stDim:unit></mwg-rs:AppliedToDimensions>",
            update.width, update.height
        ));
    }
    mwg.push_str("<mwg-rs:RegionList><rdf:Bag>");
    let mut microsoft = String::from("<MP:RegionInfo rdf:parseType=\"Resource\"><MPRI:Regions><rdf:Bag>");
    for region in &update.regions {
        mwg.push_str(&format!(
            "<rdf:li rdf:parseType=\"Resource\"><mwg-rs:Area rdf:parseType=\"Resource\"><stArea:x>{}</stArea:x><stArea:y>{}</stArea:y><stArea:w>{}</stArea:w><stArea:h>{}</stArea:h><stArea:unit>normalized</stArea:unit></mwg-rs:Area>",
            number(region.x + region.w / 2.0), number(region.y + region.h / 2.0), number(region.w), number(region.h)
        ));
        if let Some(name) = &region.name { mwg.push_str(&format!("<mwg-rs:Name>{}</mwg-rs:Name>", xml_escape_text(name))); }
        mwg.push_str("<mwg-rs:Type>Face</mwg-rs:Type></rdf:li>");
        microsoft.push_str("<rdf:li rdf:parseType=\"Resource\">");
        if let Some(name) = &region.name { microsoft.push_str(&format!("<MPReg:PersonDisplayName>{}</MPReg:PersonDisplayName>", xml_escape_text(name))); }
        microsoft.push_str(&format!(
            "<MPReg:Rectangle>{}, {}, {}, {}</MPReg:Rectangle></rdf:li>",
            number(region.x), number(region.y), number(region.w), number(region.h)
        ));
    }
    mwg.push_str("</rdf:Bag></mwg-rs:RegionList></mwg-rs:Regions>");
    microsoft.push_str("</rdf:Bag></MPRI:Regions></MP:RegionInfo>");
    let namespaces = [
        ("mwg-rs", MWG_REGIONS_NS), ("stArea", ST_AREA_NS), ("stDim", ST_DIM_NS),
        ("MP", MP_NS), ("MPRI", MP_REGION_INFO_NS), ("MPReg", MP_REGION_NS),
    ];
    insert_description_children(&updated, &format!("{mwg}{microsoft}"), &namespaces).unwrap_or(updated)
}

/// Zones de visage d'un fichier telles qu'il les contient (paquet intégré, sinon sidecar ; ou sidecar prioritaire en mode sidecar seul),
/// quel que soit le réglage de lecture des visages : sert à vérifier une écriture.
pub fn read_face_regions(path: &Path) -> Vec<crate::faces::FaceRegion> {
    if crate::exiftool::sidecar_only() {
        if let Some(text) = read_sidecar(path) {
            return crate::faces::parse_regions(&text);
        }
    }
    if let Some(embedded) = read_embedded_xmp(path) {
        let regions = crate::faces::parse_regions(&embedded);
        if !regions.is_empty() { return regions; }
    }
    read_sidecar(path).map(|text| crate::faces::parse_regions(&text)).unwrap_or_default()
}

/// Face regions stored inside the image file itself, ignoring any `.xmp` sidecar (used for sidecar conflict detection).
pub(crate) fn read_face_regions_without_sidecar(path: &Path) -> Vec<crate::faces::FaceRegion> {
    read_embedded_xmp(path).map(|embedded| crate::faces::parse_regions(&embedded)).unwrap_or_default()
}

/// Resized copies with pixel rotation (resize.rs): only face regions in the XMP packet are rotated to match the output image
/// (EXIF `orientation`), and `AppliedToDimensions` is updated to the output size. Non-face MWG regions are not re-oriented on resized
/// copies, and originals are never modified by this function. If there are no regions, the packet is returned unchanged.
pub(crate) fn rotate_xmp_regions(xml: &str, orientation: u32, width: i64, height: i64) -> String {
    let regions = crate::faces::parse_regions(xml);
    if regions.is_empty() || orientation <= 1 { return xml.to_string(); }
    let rotated = regions
        .into_iter()
        .map(|region| {
            let [x, y, w, h] = crate::face_detect::orient_rect([region.x, region.y, region.w, region.h], orientation);
            RegionWrite { name: region.name, x, y, w, h }
        })
        .collect();
    update_xmp_regions(xml, &RegionsUpdate { regions: rotated, width, height })
}

// "Photoshop 3.0" followed by a NUL byte.
const PHOTOSHOP_HEADER: &[u8; 14] = b"Photoshop 3.0\0";
const IPTC_RESOURCE_ID: u16 = 0x0404;

struct PhotoshopResource { id: u16, data: Vec<u8> }

/// Ressources « 8BIM » d'un segment Photoshop (contenu après l'en-tête), plus les octets éventuels qui les suivent, conservés tels quels.
fn parse_photoshop_resources(payload: &[u8]) -> (Vec<PhotoshopResource>, Vec<u8>) {
    let mut resources = Vec::new();
    let mut p = 0;
    while p + 12 <= payload.len() && &payload[p..p + 4] == b"8BIM" {
        let id = u16::from_be_bytes([payload[p + 4], payload[p + 5]]);
        let name_length = payload[p + 6] as usize;
        let name_start = p + 7;
        let mut q = name_start + name_length;
        if !(1 + name_length).is_multiple_of(2) { q += 1; }
        if q + 4 > payload.len() { break; }
        let size = u32::from_be_bytes([payload[q], payload[q + 1], payload[q + 2], payload[q + 3]]) as usize;
        let data_start = q + 4;
        if data_start + size > payload.len() { break; }
        resources.push(PhotoshopResource { id, data: payload[data_start..data_start + size].to_vec() });
        p = data_start + size;
        if !size.is_multiple_of(2) { p += 1; }
    }
    let trailer = payload.get(p..).map(<[u8]>::to_vec).unwrap_or_default();
    (resources, trailer)
}

pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes { return text; }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) { end -= 1; }
    &text[..end]
}

pub(crate) fn image_gone(image_path: &Path) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotFound, format!("Fichier introuvable (déplacé, renommé ou supprimé ?) : {}", image_path.display()))
}

/// Sidecar an image's metadata is written to (see `sidecar_target`).
pub(crate) struct SidecarTarget {
    pub path: std::path::PathBuf,
    /// `path` already exists: it is updated in place.
    pub exists: bool,
    /// `path` is to be created from this existing sidecar (`photo.xmp` or `photo.ext.xmp`) so the image keeps its values.
    pub seed: Option<std::path::PathBuf>,
    /// Old sidecar path when migrating from the other naming convention (may be trashed after creation if configured and unshared).
    pub migrated_from: Option<std::path::PathBuf>,
}

/// Resolves the XMP sidecar write target for `image_path` according to `exiftool::compatible_sidecar_naming()`:
/// - When `compatible_naming` is false (`photo.ext.xmp` preferred): reuses `photo.ext.xmp` if present, otherwise migrates from `photo.xmp` if present, otherwise creates `photo.ext.xmp`.
/// - When `compatible_naming` is true (`photo.xmp` preferred): reuses `photo.xmp` if present (shared across extensions), otherwise migrates from `photo.ext.xmp` if present, otherwise creates `photo.xmp`.
pub(crate) fn sidecar_target(image_path: &Path) -> SidecarTarget {
    let compatible_naming = crate::exiftool::compatible_sidecar_naming();
    let [appended, compatible] = sidecar_candidates(image_path);
    #[cfg(not(windows))]
    {
        let entries = image_path
            .parent()
            .and_then(|parent| fs::read_dir(parent).ok())
            .map(|dir| dir.flatten().map(|entry| entry.path()).collect::<Vec<_>>());
        return sidecar_target_from_dir_entries(image_path, &appended, &compatible, entries.as_deref(), compatible_naming);
    }
    #[cfg(windows)]
    {
        let _ = image_path;
        let (preferred, fallback) = if compatible_naming { (&compatible, &appended) } else { (&appended, &compatible) };
        if preferred.is_file() {
            return SidecarTarget { path: preferred.clone(), exists: true, seed: None, migrated_from: None };
        }
        if fallback.is_file() {
            return SidecarTarget {
                path: preferred.clone(),
                exists: false,
                seed: Some(fallback.clone()),
                migrated_from: Some(fallback.clone()),
            };
        }
        SidecarTarget { path: preferred.clone(), exists: false, seed: None, migrated_from: None }
    }
}

#[cfg(any(not(windows), test))]
fn find_case_insensitive_file(entries: &[std::path::PathBuf], expected: &Path) -> Option<std::path::PathBuf> {
    let expected_name = expected.file_name()?.to_string_lossy();
    if let Some(exact) = entries.iter().find(|entry| entry.file_name().is_some_and(|name| name.to_string_lossy() == expected_name)) {
        return Some(exact.clone());
    }
    let expected_lower = expected_name.to_lowercase();
    entries
        .iter()
        .find(|entry| entry.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase() == expected_lower))
        .cloned()
}

/// Resolves the write target on case-sensitive filesystems using a single `read_dir` slice.
#[cfg(any(not(windows), test))]
pub(crate) fn sidecar_target_from_dir_entries(
    _image_path: &Path,
    appended: &Path,
    compatible: &Path,
    entries: Option<&[std::path::PathBuf]>,
    compatible_naming: bool,
) -> SidecarTarget {
    let (preferred, fallback) = if compatible_naming { (compatible, appended) } else { (appended, compatible) };
    let Some(entries) = entries else {
        if fallback.is_file() {
            return SidecarTarget {
                path: preferred.to_path_buf(),
                exists: false,
                seed: Some(fallback.to_path_buf()),
                migrated_from: Some(fallback.to_path_buf()),
            };
        }
        return SidecarTarget { path: preferred.to_path_buf(), exists: false, seed: None, migrated_from: None };
    };
    if let Some(found_preferred) = find_case_insensitive_file(entries, preferred) {
        return SidecarTarget { path: found_preferred, exists: true, seed: None, migrated_from: None };
    }
    if let Some(found_fallback) = find_case_insensitive_file(entries, fallback) {
        return SidecarTarget {
            path: preferred.to_path_buf(),
            exists: false,
            seed: Some(found_fallback.clone()),
            migrated_from: Some(found_fallback),
        };
    }
    SidecarTarget { path: preferred.to_path_buf(), exists: false, seed: None, migrated_from: None }
}

/// True if another file of the folder with the same name without extension (case ignored), not a `.xmp`, shares `photo.xmp` with the image.
/// None if the folder cannot be read.
pub(crate) fn has_same_stem_sibling(image_path: &Path) -> Option<bool> {
    same_stem_siblings(image_path).map(|siblings| !siblings.is_empty())
}

fn same_stem_siblings(image_path: &Path) -> Option<Vec<std::path::PathBuf>> {
    let stem = image_path.file_stem()?.to_string_lossy().to_lowercase();
    let siblings = fs::read_dir(image_path.parent()?).ok()?.flatten().map(|entry| entry.path()).filter(|other| {
        other != image_path
            && other.file_stem().is_some_and(|name| name.to_string_lossy().to_lowercase() == stem)
            && !other.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("xmp"))
    });
    Some(siblings.collect())
}

/// Content of the sidecar an image reads: active sidecar (`photo.ext.xmp` or `photo.xmp` depending on `compatible_sidecar_naming()`).
/// Never both merged: once an image has its preferred sidecar, a removed value must not come back from the other form.
pub(crate) fn read_sidecar(image_path: &Path) -> Option<String> {
    fs::read_to_string(active_sidecar(image_path)?).ok()
}

/// Appends `suffix` to `path` at the `OsString` level so non-UTF8 paths on Unix are preserved losslessly.
pub(crate) fn append_os_suffix(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

/// Distinguishes whether an image's active sidecar is its own (`photo.ext.xmp` / `.XMP`)
/// or the digiKam/Lightroom-compatible form (`photo.xmp` / `.XMP`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActiveSidecar {
    Appended(std::path::PathBuf),
    Compatible(std::path::PathBuf),
}

impl ActiveSidecar {
    pub(crate) fn into_path(self) -> std::path::PathBuf {
        match self {
            Self::Appended(path) | Self::Compatible(path) => path,
        }
    }
}

fn check_appended_sidecar(image_path: &Path, appended: std::path::PathBuf) -> Option<ActiveSidecar> {
    if appended.is_file() {
        return Some(ActiveSidecar::Appended(appended));
    }
    #[cfg(not(windows))]
    {
        let appended_upper = append_os_suffix(image_path, ".XMP");
        if appended_upper.is_file() {
            return Some(ActiveSidecar::Appended(appended_upper));
        }
    }
    #[cfg(windows)]
    let _ = image_path;
    None
}

fn check_compatible_sidecar(image_path: &Path, compatible: std::path::PathBuf) -> Option<ActiveSidecar> {
    if compatible.is_file() {
        return Some(ActiveSidecar::Compatible(compatible));
    }
    #[cfg(not(windows))]
    {
        let compatible_upper = image_path.with_extension("XMP");
        if compatible_upper.is_file() {
            return Some(ActiveSidecar::Compatible(compatible_upper));
        }
    }
    #[cfg(windows)]
    let _ = image_path;
    None
}

/// Resolves the active XMP sidecar for `image_path` in O(1) without directory listing.
/// Checks `photo.xmp` first when `compatible_sidecar_naming()` is enabled, otherwise `photo.ext.xmp` first.
/// On non-Windows case-sensitive filesystems, checks `.xmp` then uppercase `.XMP` for each form.
pub(crate) fn active_sidecar_kind(image_path: &Path) -> Option<ActiveSidecar> {
    let [appended, compatible] = sidecar_candidates(image_path);
    if crate::exiftool::compatible_sidecar_naming() {
        check_compatible_sidecar(image_path, compatible)
            .or_else(|| check_appended_sidecar(image_path, appended))
    } else {
        check_appended_sidecar(image_path, appended)
            .or_else(|| check_compatible_sidecar(image_path, compatible))
    }
}

/// The sidecar an image reads, if it exists: `photo.ext.xmp`, else `photo.xmp` (the same choice as `read_sidecar`, which reads it). Its
/// modification date joins the image's in `photos.effective_modified` (`library_sync.rs`), since a sidecar write never touches the image file.
pub(crate) fn active_sidecar(image_path: &Path) -> Option<std::path::PathBuf> {
    active_sidecar_kind(image_path).map(ActiveSidecar::into_path)
}

/// Possible XMP sidecars of an image in priority order: `photo.ext.xmp`, then `photo.xmp` (digiKam-compatible).
/// Single place where these names are constructed so read and write always target the same files
/// (`with_extension` only replaces the last extension: `IMG.2024.cr2` -> `IMG.2024.xmp`).
pub(crate) fn sidecar_candidates(image_path: &Path) -> [std::path::PathBuf; 2] {
    [append_os_suffix(image_path, ".xmp"), image_path.with_extension("xmp")]
}

/// Sidecar `.xmp` that still supplies an old value when a JPEG/HEIC file is modified or erased in-place.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SidecarConflict {
    pub sidecar_path: String,
    pub sidecar_name: String,
    pub shared: bool,
}

/// Returns a `SidecarConflict` when `path` is written in-file (JPEG/HEIC), has an active `.xmp` sidecar,
/// and `embedded_matches()` confirms the image file itself holds the expected written/erased values
/// (meaning the mismatch on read-back comes solely from the untouched sidecar).
pub(crate) fn detect_sidecar_conflict(path: &Path, embedded_matches: impl FnOnce() -> bool) -> Option<SidecarConflict> {
    if !crate::exiftool::writes_in_file(path) { return None; }
    let active = active_sidecar_kind(path)?;
    if !embedded_matches() { return None; }
    let (sidecar, shared) = match active {
        ActiveSidecar::Appended(sidecar) => (sidecar, false),
        ActiveSidecar::Compatible(sidecar) => (sidecar, has_same_stem_sibling(path).unwrap_or(true)),
    };
    let sidecar_name = sidecar.file_name()?.to_string_lossy().into_owned();
    Some(SidecarConflict { sidecar_path: sidecar.to_string_lossy().into_owned(), sidecar_name, shared })
}

/// Writes `update` (keywords, title, description, rights, regions, GPS) via `ExifTool` while the caller already holds `exiftool::path_lock`.
pub(crate) fn write_metadata_locked(
    image_path: &str,
    guard: &std::sync::MutexGuard<'static, ()>,
    update: &MetadataUpdate,
) -> std::io::Result<()> {
    crate::exiftool::write_metadata_locked(Path::new(image_path), guard, update)
}

/// Vérification après écriture du titre et de la description : chaque source écrite doit contenir la valeur demandée (coupée à la longueur
/// maximale du champ). None si tout est conforme, sinon la description de l'écart.
pub fn text_mismatch(path: &Path, update: &MetadataUpdate, meta: &ExifMetadata) -> Option<String> {
    text_mismatch_for_mode(path, update, meta, crate::exiftool::writes_in_file(path))
}

pub(crate) fn text_mismatch_for_mode(
    path: &Path,
    update: &MetadataUpdate,
    meta: &ExifMetadata,
    writes_in_file: bool,
) -> Option<String> {
    let jpeg = matches!(path.extension().and_then(|value| value.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("jpg" | "jpeg"))
        && writes_in_file;
    let with_exif = jpeg;
    if let Some(title) = update.clean_title() {
        let mut sources = vec![0, 1];
        if jpeg { sources.push(2); }
        if with_exif { sources.push(3); }
        for index in sources {
            let expected = if index == 2 { clean_title(truncate_utf8(&title, 64)) } else { clean_title(&title) };
            if meta.text_sources.title[index] != expected { return Some(format!("Titre relu différent ({})", TITLE_SOURCE_IDS[index])); }
        }
    }
    if let Some(description) = update.clean_description() {
        let mut sources = vec![0, 1, 2, 3];
        if jpeg { sources.extend([4, 8]); }
        if with_exif { sources.extend([5, 6, 7]); }
        for index in sources {
            let expected = match index {
                4 => clean_text(truncate_utf8(&description, 65533)),
                5 => clean_exif_description(&description),
                8 => clean_text(truncate_utf8(&description, 2000)),
                _ => clean_text(&description),
            };
            if meta.text_sources.description[index] != expected {
                return Some(format!("Description relue différente ({})", DESCRIPTION_SOURCE_IDS[index]));
            }
        }
    }
    rights_mismatch_for_mode(path, update, meta, writes_in_file)
}

/// Vérification après écriture de l'auteur et des droits : mêmes sources que pour le titre (XMP toujours, IPTC pour un JPEG, EXIF pour un JPEG écrit
/// par `ExifTool`), valeurs coupées à la longueur maximale du champ IPTC, `©` remplacé par `(c)` dans l'EXIF Copyright.
fn rights_mismatch_for_mode(
    path: &Path,
    update: &MetadataUpdate,
    meta: &ExifMetadata,
    writes_in_file: bool,
) -> Option<String> {
    let jpeg = matches!(path.extension().and_then(|value| value.to_str()).map(str::to_ascii_lowercase).as_deref(), Some("jpg" | "jpeg"))
        && writes_in_file;
    let with_exif = jpeg;
    let sources = &meta.rights_sources;
    // The source holds exactly `expected`, or nothing when `expected` is empty.
    let differs = |actual: &Option<String>, expected: &str| *actual != (!expected.is_empty()).then(|| expected.to_string());
    if let Some(authors) = update.author_list() {
        let joined = authors.join("; ");
        let iptc = authors.iter().map(|name| truncate_utf8(name, 32)).filter(|name| !name.is_empty()).collect::<Vec<_>>().join("; ");
        let mut checks: Vec<(usize, String)> = vec![(0, joined.clone()), (1, joined.clone())];
        if jpeg { checks.push((2, iptc)); }
        if with_exif { checks.push((3, joined)); }
        for (index, expected) in checks {
            if differs(&sources.author[index], &expected) { return Some(format!("Auteur relu différent ({})", AUTHOR_SOURCE_IDS[index])); }
        }
    }
    if let Some(copyright) = update.clean_copyright() {
        let mut checks: Vec<(usize, String)> = vec![(0, copyright.clone()), (1, copyright.clone())];
        if jpeg { checks.push((2, clean_title(truncate_utf8(&copyright, 128)).unwrap_or_default())); }
        if with_exif { checks.push((3, copyright.replace('©', "(c)"))); }
        for (index, expected) in checks {
            if differs(&sources.copyright[index], &expected) { return Some(format!("Copyright relu différent ({})", COPYRIGHT_SOURCE_IDS[index])); }
        }
    }
    if let Some(credit) = update.clean_credit() {
        let mut checks: Vec<(usize, String)> = vec![(0, credit.clone())];
        if jpeg { checks.push((1, clean_title(truncate_utf8(&credit, 32)).unwrap_or_default())); }
        for (index, expected) in checks {
            if differs(&sources.credit[index], &expected) { return Some(format!("Crédit relu différent ({})", CREDIT_SOURCE_IDS[index])); }
        }
    }
    if let Some(terms) = update.clean_usage_terms() {
        if differs(&sources.usage_terms[0], &terms) { return Some(format!("Conditions d'utilisation relues différentes ({})", USAGE_TERMS_SOURCE_IDS[0])); }
    }
    if let Some(email) = update.clean_author_email() {
        if differs(&sources.author_email[0], &email) { return Some(format!("E-mail de l'auteur relu différent ({})", AUTHOR_EMAIL_SOURCE_IDS[0])); }
    }
    None
}

/// Parses a positive focal length in mm from EXIF/XMP or user input (`"50"`, `"50 mm"`, `"50/1"`, `"245/10"`, `"24,5"`).
/// Values `<= 0` (such as `"0 mm"` written by cameras with manual lenses) return `None`.
pub(crate) fn parse_focal_mm(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\0').trim();
    let without_unit = trimmed
        .strip_suffix("mm")
        .or_else(|| trimmed.strip_suffix("MM"))
        .or_else(|| trimmed.strip_suffix("Mm"))
        .unwrap_or(trimmed)
        .trim();
    if without_unit.is_empty() {
        return None;
    }
    let val = if let Some((num_s, den_s)) = without_unit.split_once('/') {
        let num: f64 = num_s.trim().replace(',', ".").parse().ok()?;
        let den: f64 = den_s.trim().replace(',', ".").parse().ok()?;
        if den <= 0.0 {
            return None;
        }
        num / den
    } else {
        without_unit.replace(',', ".").parse::<f64>().ok()?
    };
    (val.is_finite() && val > 0.0 && val <= 100_000.0).then_some(val)
}

fn format_focal_number(mm: f64) -> String {
    let rounded = (mm * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub(crate) fn format_focal_mm(mm: f64) -> String {
    format!("{} mm", format_focal_number(mm))
}

pub(crate) fn format_focal_exiftool(mm: f64) -> String {
    format_focal_number(mm)
}

/// Verifies after writing gear fields (`camera_make`, `camera_model`, `lens`, `focal_length`) that all written sources match.
pub fn gear_mismatch(path: &Path, update: &MetadataUpdate, meta: &ExifMetadata) -> Option<String> {
    gear_mismatch_for_mode(update, meta, crate::exiftool::writes_in_file(path))
}

pub(crate) fn gear_mismatch_for_mode(
    update: &MetadataUpdate,
    meta: &ExifMetadata,
    writes_in_file: bool,
) -> Option<String> {
    if let Some(lens) = update.clean_lens() {
        let expected = clean_title(&lens);
        let mut indices = vec![0usize, 1];
        if writes_in_file {
            indices.push(2);
        }
        for index in indices {
            if meta.lens_sources[index] != expected {
                return Some(format!("Objectif relu différent ({})", LENS_SOURCE_IDS[index]));
            }
        }
    }
    if let Some(make) = update.clean_camera_make() {
        let expected = clean_title(&make);
        let indices: &[usize] = if writes_in_file { &[0, 1] } else { &[0] };
        for &index in indices {
            if meta.camera_make_sources[index] != expected {
                return Some(format!("Fabricant relu différent ({})", CAMERA_SOURCE_IDS[index]));
            }
        }
    }
    if let Some(model) = update.clean_camera_model() {
        let expected = clean_title(&model);
        let indices: &[usize] = if writes_in_file { &[0, 1] } else { &[0] };
        for &index in indices {
            if meta.camera_model_sources[index] != expected {
                return Some(format!("Modèle relu différent ({})", CAMERA_SOURCE_IDS[index]));
            }
        }
    }
    if let Some(focal) = update.clean_focal_length() {
        let expected_mm = (!focal.is_empty()).then(|| parse_focal_mm(&focal)).flatten();
        let indices: &[usize] = if writes_in_file { &[0, 1] } else { &[0] };
        for &index in indices {
            let actual_mm = meta.focal_sources[index].as_deref().and_then(parse_focal_mm);
            let matches = match (expected_mm, actual_mm) {
                (None, None) => true,
                (Some(e), Some(a)) => (e - a).abs() < 0.015,
                _ => false,
            };
            if !matches {
                return Some(format!("Focale relue différente ({})", FOCAL_SOURCE_IDS[index]));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Détail complet des métadonnées (fenêtre « Infos ») : EXIF, XMP et IPTC tels qu'ils sont dans le fichier.
// ---------------------------------------------------------------------------

#[derive(serde::Serialize)]
pub struct MetadataEntry {
    pub key: String,
    pub value: String,
}

#[derive(serde::Serialize, Default)]
pub struct MetadataDetails {
    pub file: Vec<MetadataEntry>,
    pub exif: Vec<MetadataEntry>,
    pub xmp: Vec<MetadataEntry>,
    pub iptc: Vec<MetadataEntry>,
}

const MAX_DETAIL_VALUE_CHARS: usize = 1000;

fn detail_entry(key: impl Into<String>, value: impl AsRef<str>) -> MetadataEntry {
    let value = value.as_ref().trim();
    let value = if value.chars().count() > MAX_DETAIL_VALUE_CHARS {
        format!("{}…", value.chars().take(MAX_DETAIL_VALUE_CHARS).collect::<String>())
    } else {
        value.to_string()
    };
    MetadataEntry { key: key.into(), value }
}

fn read_exif_entries(path: &Path) -> Vec<MetadataEntry> {
    let mut entries: Vec<MetadataEntry> = Vec::new();
    for exif in crate::thumbnails::read_exif_sources(path) {
        for field in exif.fields() {
            // Miniature intégrée (IFD 1) et MakerNote (binaire propriétaire) écartés ; un tag déjà lu dans une autre source (CR3) n'est pas répété.
            if field.ifd_num != In::PRIMARY || field.tag == Tag::MakerNote { continue; }
            let key = field.tag.to_string();
            if entries.iter().any(|entry| entry.key == key) { continue; }
            let value = field.display_value().with_unit(&exif).to_string();
            entries.push(detail_entry(key, value.trim_matches('"')));
        }
    }
    entries
}

/// Paquet XMP du fichier : celui intégré au JPEG, sinon le sidecar (ou sidecar en priorité en mode sidecar seul).
fn read_xmp_packet(path: &Path) -> Option<String> {
    read_xmp_packet_with_mode(path, crate::exiftool::sidecar_only())
}

pub(crate) fn read_xmp_packet_with_mode(path: &Path, sidecar_only: bool) -> Option<String> {
    if sidecar_only {
        return read_sidecar(path).or_else(|| read_embedded_xmp(path));
    }
    if let Some(embedded) = read_embedded_xmp(path) { return Some(embedded); }
    read_sidecar(path)
}

/// Fin (position du `>`) de la balise XML qui commence en `start`, en ignorant les `>` des valeurs entre guillemets.
pub(crate) fn xml_tag_end(xml: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, byte) in xml.as_bytes()[start..].iter().enumerate() {
        match (quote, *byte) {
            (Some(open), current) if current == open => quote = None,
            (None, b'"' | b'\'') => quote = Some(*byte),
            (None, b'>') => return Some(start + offset),
            _ => {}
        }
    }
    None
}

fn xml_attributes(text: &str) -> Vec<(String, String)> {
    let mut result = Vec::new();
    let mut rest = text;
    while let Some(equal) = rest.find('=') {
        let key = rest[..equal].trim().to_string();
        let after = rest[equal + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else { break; };
        let body = &after[1..];
        let Some(end) = body.find(quote) else { break; };
        if !key.is_empty() { result.push((key, body[..end].to_string())); }
        rest = &body[end + 1..];
    }
    result
}

/// Liste à plat les propriétés d'un paquet XMP : attributs de `rdf:Description` et éléments simples ;
/// les listes (`rdf:Bag`, `rdf:Seq`, `rdf:Alt`) sont jointes par des virgules et les structures imbriquées ignorées.
fn list_xmp_properties(xml: &str) -> Vec<MetadataEntry> {
    let mut entries = Vec::new();
    let mut pos = 0;
    let mut property: Option<String> = None;
    let mut items: Vec<String> = Vec::new();
    let mut text = String::new();
    while pos < xml.len() {
        let Some(relative) = xml[pos..].find('<') else { break; };
        text.push_str(&xml[pos..pos + relative]);
        let tag_start = pos + relative;
        if xml[tag_start..].starts_with("<!--") {
            pos = xml[tag_start..].find("-->").map_or(xml.len(), |end| tag_start + end + 3);
            continue;
        }
        let Some(tag_end) = xml_tag_end(xml, tag_start) else { break; };
        let inner = &xml[tag_start + 1..tag_end];
        pos = tag_end + 1;
        if inner.starts_with('?') || inner.starts_with('!') {
            text.clear();
            continue;
        }
        if let Some(closing) = inner.strip_prefix('/') {
            let name = closing.trim();
            if name == "rdf:li" {
                let value = xml_unescape(text.trim());
                if !value.is_empty() { items.push(value); }
            } else if property.as_deref() == Some(name) {
                let values = if items.is_empty() {
                    let value = xml_unescape(text.trim());
                    if value.is_empty() { Vec::new() } else { vec![value] }
                } else {
                    std::mem::take(&mut items)
                };
                if !values.is_empty() { entries.push(detail_entry(name, values.join(", "))); }
                property = None;
                items.clear();
            }
            text.clear();
            continue;
        }
        let self_closing = inner.ends_with('/');
        let body = inner.trim_end_matches('/');
        let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let (name, attributes) = body.split_at(name_end);
        text.clear();
        if name == "rdf:Description" {
            for (key, value) in xml_attributes(attributes) {
                if key.starts_with("xmlns") || key == "rdf:about" { continue; }
                entries.push(detail_entry(key, xml_unescape(&value)));
            }
        } else if property.is_none() && !self_closing && !name.starts_with("rdf:") && !name.starts_with("x:") {
            property = Some(name.to_string());
            items.clear();
        }
    }
    entries
}

fn iptc_dataset_name(dataset: u8) -> String {
    let name = match dataset {
        5 => "ObjectName", 15 => "Category", 20 => "SupplementalCategories", 25 => "Keywords",
        40 => "SpecialInstructions", 55 => "DateCreated", 60 => "TimeCreated", 80 => "By-line",
        85 => "By-lineTitle", 90 => "City", 92 => "Sub-location", 95 => "Province-State",
        100 => "CountryCode", 101 => "CountryName", 103 => "OriginalTransmissionReference",
        105 => "Headline", 110 => "Credit", 115 => "Source", 116 => "CopyrightNotice",
        120 => "Caption-Abstract", 122 => "Writer-Editor",
        other => return format!("2:{other:03}"),
    };
    name.to_string()
}

/// Collects IPTC record-2 datasets from a block, grouping repeated values (e.g. keywords).
fn collect_iptc_datasets(iptc: &[u8], grouped: &mut Vec<(u8, Vec<String>)>) {
    for_each_iptc_dataset(iptc, |record, dataset, raw| {
        if record != 2 { return; }
        let value = String::from_utf8_lossy(raw).trim().to_string();
        if value.is_empty() { return; }
        match grouped.iter_mut().find(|item| item.0 == dataset) {
            Some(item) => if !item.1.contains(&value) { item.1.push(value); },
            None => grouped.push((dataset, vec![value])),
        }
    });
}

fn read_iptc_entries(path: &Path) -> Vec<MetadataEntry> {
    let Ok(file) = fs::File::open(path) else { return Vec::new(); };
    let mut bytes = Vec::new();
    if file.take(16 * 1024 * 1024).read_to_end(&mut bytes).is_err() { return Vec::new(); }
    let mut grouped: Vec<(u8, Vec<String>)> = Vec::new();
    for segment in jpeg_segments(&bytes).filter(|segment| segment.marker == 0xed) {
        let data = segment.content(&bytes);
        if !data.starts_with(PHOTOSHOP_HEADER) { continue; }
        let (resources, _) = parse_photoshop_resources(&data[PHOTOSHOP_HEADER.len()..]);
        for resource in resources.iter().filter(|resource| resource.id == IPTC_RESOURCE_ID) { collect_iptc_datasets(&resource.data, &mut grouped); }
    }
    grouped.into_iter().map(|(dataset, values)| detail_entry(iptc_dataset_name(dataset), values.join(", "))).collect()
}

/// Returns true if `path` is a JPEG whose IPTC block contains non-UTF-8 (e.g. Latin-1) record-2 values
/// without a `1:90` (`CodedCharacterSet`) UTF-8 escape sequence (`\x1b%G`). Used to recode legacy IPTC
/// fields to UTF-8 before adding `-IPTC:CodedCharacterSet=UTF8`, without touching already-UTF-8 files.
pub(crate) fn jpeg_has_legacy_non_utf8_iptc(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else { return false; };
    let mut bytes = Vec::new();
    if file.take(16 * 1024 * 1024).read_to_end(&mut bytes).is_err() { return false; }
    let mut has_non_utf8 = false;
    for segment in jpeg_segments(&bytes).filter(|segment| segment.marker == 0xed) {
        let data = segment.content(&bytes);
        if !data.starts_with(PHOTOSHOP_HEADER) { continue; }
        let (resources, _) = parse_photoshop_resources(&data[PHOTOSHOP_HEADER.len()..]);
        for iptc in resources.iter().filter(|r| r.id == IPTC_RESOURCE_ID).map(|r| r.data.as_slice()) {
            let mut q = 0;
            while q + 5 <= iptc.len() {
                if iptc[q] != 0x1c { q += 1; continue; }
                let record = iptc[q + 1];
                let dataset = iptc[q + 2];
                let mut value_len = u16::from_be_bytes([iptc[q + 3], iptc[q + 4]]) as usize;
                let mut header = 5;
                if value_len & 0x8000 != 0 {
                    let n = value_len & 0x7fff;
                    if n == 0 || n > 4 || q + 5 + n > iptc.len() { break; }
                    value_len = 0;
                    for byte in &iptc[q + 5..q + 5 + n] { value_len = (value_len << 8) | *byte as usize; }
                    header += n;
                }
                if q + header + value_len > iptc.len() { break; }
                let value = &iptc[q + header..q + header + value_len];
                if record == 1 && dataset == 90 && value == b"\x1b%G" {
                    return false;
                }
                if record == 2 && !value.is_ascii() && std::str::from_utf8(value).is_err() {
                    has_non_utf8 = true;
                }
                q += header + value_len;
            }
        }
    }
    has_non_utf8
}

/// Tout ce que la fenêtre « Infos » affiche : fichier, EXIF, XMP et IPTC. Les clés `file` sont traduites côté interface.
pub fn read_metadata_details(path: &Path) -> MetadataDetails {
    let mut details = MetadataDetails::default();
    if let Ok(metadata) = fs::metadata(path) {
        details.file.push(detail_entry("path", path.display().to_string()));
        details.file.push(detail_entry("size", format!("{:.2} MB", metadata.len() as f64 / 1024.0 / 1024.0)));
    }
    if let Some(sidecar) = active_sidecar(path) {
        if let Some(name) = sidecar.file_name() {
            details.file.push(detail_entry("sidecar", name.to_string_lossy()));
        }
    }
    if crate::video::is_video_path(path) {
        // Vidéo : seulement le sidecar XMP (pas d'EXIF, d'IPTC ni de dimensions à lire dans le fichier).
        if let Some(packet) = read_xmp_packet(path) { details.xmp = list_xmp_properties(&packet); }
        return details;
    }
    if let Some((width, height)) = read_image_dimensions(path) {
        details.file.push(detail_entry("dimensions", format!("{width} x {height} ({:.1} MP)", f64::from(width) * f64::from(height) / 1_000_000.0)));
    }
    details.exif = read_exif_entries(path);
    if let Some(packet) = read_xmp_packet(path) { details.xmp = list_xmp_properties(&packet); }
    details.iptc = read_iptc_entries(path);
    details
}

#[cfg(test)]
#[path = "tests/exif.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/exif_rights.rs"]
mod rights_tests;
