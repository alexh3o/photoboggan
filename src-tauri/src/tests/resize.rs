//! Tests of resize.rs: output size (never enlarged), formats, metadata copy, conflict policies, refusals. Synthetic files only; the
//! "Replace" policy is not tested here because it sends the existing file to the real trash.

use super::*;
use crate::test_support::*;

fn options(mode: ResizeMode, value: u32, format: OutputFormat) -> ResizeOptions {
    ResizeOptions {
        mode, value, format, jpeg_quality: 85, png_compression: PngCompression::Fast, keep_metadata: true, clear_marks: false,
        copy_sidecar: false,
        destination: None, preserve_folder_structure: false, source_root: None, suffix: "_s".into(), conflict: ConflictPolicy::Ask,
    }
}

/// A 64×48 JPEG source in a fresh folder.
fn source() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    fs::write(&path, jpeg_bytes(64, 48)).unwrap();
    (dir, path)
}

fn done(outcome: ResizeOutcome) -> (PathBuf, u32, u32) {
    match outcome {
        ResizeOutcome::Done { output, width, height } => (PathBuf::from(output), width, height),
        _ => panic!("expected a written file"),
    }
}

/// Only the source and the outputs: no `.photoboggan-resize-*.tmp` left behind.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn jpeg_is_reduced_to_the_longest_side_and_the_source_is_untouched() {
    let (dir, path) = source();
    let before = fs::read(&path).unwrap();
    let (output, width, height) = done(resize_photo(&path, &options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg)).unwrap());
    assert_eq!((width, height), (16, 12));
    assert_eq!(output, dir.path().join("photo_s.jpg"));
    let (_, decoded_width, decoded_height) = decoded_pixels(&fs::read(&output).unwrap());
    assert_eq!((decoded_width, decoded_height), (16, 12));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(names(dir.path()), ["photo.jpg", "photo_s.jpg"]);
}

#[test]
fn a_photo_is_never_enlarged_and_percent_scales_both_sides() {
    let (_dir, path) = source();
    let mut big = options(ResizeMode::MaxSide, 1000, OutputFormat::Jpeg);
    big.suffix = "_big".into();
    assert_eq!(done(resize_photo(&path, &big).unwrap()).1, 64);
    let (output, width, height) = done(resize_photo(&path, &options(ResizeMode::Percent, 50, OutputFormat::Png)).unwrap());
    assert_eq!((width, height), (32, 24));
    assert!(fs::read(output).unwrap().starts_with(&[0x89, b'P', b'N', b'G']));
}

#[test]
fn chosen_destination_can_recreate_the_source_folder_hierarchy() {
    let root = tempfile::tempdir().unwrap();
    let source_dir = root.path().join("un").join("deux");
    fs::create_dir_all(&source_dir).unwrap();
    let source = source_dir.join("photo.jpg");
    fs::write(&source, jpeg_bytes(64, 48)).unwrap();
    let destination = root.path().join("output");
    fs::create_dir(&destination).unwrap();

    let mut configured = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    configured.destination = Some(destination.to_string_lossy().into_owned());
    configured.preserve_folder_structure = true;
    configured.source_root = Some(root.path().to_string_lossy().into_owned());

    let output = done(resize_photo(&source, &configured).unwrap()).0;
    assert_eq!(output, destination.join("un").join("deux").join("photo_s.jpg"));
    assert!(output.is_file());
}

#[test]
fn metadata_is_copied_into_a_jpeg_only_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    let packet = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:subject><rdf:Bag><rdf:li>KeepMe</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>";
    fs::write(&path, with_segment(&jpeg_bytes(64, 48), 0xe1, &[b"http://ns.adobe.com/xap/1.0/\0".as_slice(), packet].concat())).unwrap();

    let kept = done(resize_photo(&path, &options(ResizeMode::MaxSide, 32, OutputFormat::Jpeg)).unwrap()).0;
    assert!(contains(&fs::read(kept).unwrap(), b"KeepMe"));
    let mut bare = options(ResizeMode::MaxSide, 32, OutputFormat::Jpeg);
    bare.keep_metadata = false;
    bare.suffix = "_bare".into();
    let stripped = done(resize_photo(&path, &bare).unwrap()).0;
    assert!(!contains(&fs::read(stripped).unwrap(), b"KeepMe"));
}

#[test]
fn an_existing_target_is_asked_skipped_or_given_a_free_name_never_overwritten() {
    let (dir, path) = source();
    let target = dir.path().join("photo_s.jpg");
    fs::write(&target, b"existing").unwrap();

    let ask = resize_photo(&path, &options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg)).unwrap();
    assert!(matches!(ask, ResizeOutcome::Conflict { .. }));
    let mut skip = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    skip.conflict = ConflictPolicy::Skip;
    assert!(matches!(resize_photo(&path, &skip).unwrap(), ResizeOutcome::Skipped { .. }));
    assert_eq!(fs::read(&target).unwrap(), b"existing");

    let mut increment = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    increment.conflict = ConflictPolicy::Increment;
    assert_eq!(done(resize_photo(&path, &increment).unwrap()).0, dir.path().join("photo_s_1.jpg"));
    assert_eq!(fs::read(&target).unwrap(), b"existing");
}

#[test]
fn invalid_options_and_the_source_as_target_are_refused() {
    let (dir, path) = source();
    let mut same = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    same.suffix = String::new();
    assert!(resize_photo(&path, &same).is_err(), "would replace the original");
    assert!(resize_photo(&path, &options(ResizeMode::Percent, 0, OutputFormat::Jpeg)).is_err());
    assert!(resize_photo(&path, &options(ResizeMode::MaxSide, 0, OutputFormat::Jpeg)).is_err());
    let mut bad_suffix = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    bad_suffix.suffix = "a/b".into();
    assert!(resize_photo(&path, &bad_suffix).is_err());
    let mut missing_folder = options(ResizeMode::MaxSide, 16, OutputFormat::Jpeg);
    missing_folder.destination = Some(dir.path().join("absent").to_string_lossy().into_owned());
    assert!(resize_photo(&path, &missing_folder).is_err());
    assert_eq!(names(dir.path()), ["photo.jpg"], "nothing written");
}

#[test]
fn replace_via_backup_replaces_file_with_real_name_for_trash_and_leaves_no_backup_dir() {
    let dir = tempfile::tempdir().unwrap();
    let final_path = dir.path().join("photo.jpg");
    let temp = dir.path().join(".photoboggan-resize-test.tmp");
    fs::write(&final_path, b"old").unwrap();
    fs::write(&temp, b"new").unwrap();

    let mut trashed_name = None;
    crate::replace_file_via_backup(&temp, &final_path, |backup| {
        trashed_name = backup.file_name().map(|n| n.to_string_lossy().into_owned());
        assert_eq!(fs::read(backup).unwrap(), b"old");
        fs::remove_file(backup).map_err(|e| e.to_string())
    }).unwrap();

    assert_eq!(trashed_name.as_deref(), Some("photo.jpg"));
    assert_eq!(fs::read(&final_path).unwrap(), b"new");
    assert!(!temp.exists());
    assert_eq!(names(dir.path()), ["photo.jpg"]);
}

#[test]
fn replace_via_backup_rolls_back_when_trash_or_rename_fails() {
    let dir = tempfile::tempdir().unwrap();
    let final_path = dir.path().join("photo.jpg");
    let temp = dir.path().join(".photoboggan-resize-test.tmp");
    fs::write(&final_path, b"old").unwrap();
    fs::write(&temp, b"new").unwrap();

    let err = crate::replace_file_via_backup(&temp, &final_path, |_| Err("trash unavailable".into())).unwrap_err();
    assert!(err.contains("trash unavailable"), "{err}");
    assert_eq!(fs::read(&final_path).unwrap(), b"old");
    assert!(!temp.exists());
    assert_eq!(names(dir.path()), ["photo.jpg"]);

    let missing_temp = dir.path().join(".photoboggan-resize-missing.tmp");
    assert!(crate::replace_file_via_backup(&missing_temp, &final_path, |_| Ok(())).is_err());
    assert_eq!(fs::read(&final_path).unwrap(), b"old");
    assert_eq!(names(dir.path()), ["photo.jpg"]);
}

#[test]
fn patch_xmp_orientation_handles_truncated_and_multibyte_utf8_without_panic() {
    // Truncated attribute, multi-byte UTF-8 immediately after '=', unclosed quote, truncated element.
    for malformed in [
        b"tiff:Orientation=".as_slice(),
        "tiff:Orientation=é".as_bytes(),
        b"tiff:Orientation=\"6",
        b"<tiff:Orientation>",
    ] {
        assert_eq!(patch_xmp_orientation(malformed), malformed);
    }
    // Valid attribute and element forms are still patched to 1.
    assert_eq!(patch_xmp_orientation(br#"<rdf:Description tiff:Orientation="6"/>"#), br#"<rdf:Description tiff:Orientation="1"/>"#);
    assert_eq!(patch_xmp_orientation(br#"<rdf:Description tiff:Orientation='8'/>"#), br#"<rdf:Description tiff:Orientation='1'/>"#);
    assert_eq!(patch_xmp_orientation(b"<tiff:Orientation>3</tiff:Orientation>"), b"<tiff:Orientation>1</tiff:Orientation>");
}

#[test]
fn patch_exif_and_clear_rating_handle_u32_max_offset_without_panic() {
    let mut bad_ifd0 = b"Exif\0\0II*\0".to_vec();
    bad_ifd0.extend_from_slice(&u32::MAX.to_le_bytes());
    let original = bad_ifd0.clone();
    patch_exif(&mut bad_ifd0, 800, 600, 6);
    clear_exif_rating(&mut bad_ifd0);
    assert_eq!(bad_ifd0, original);
}

#[test]
fn copy_sidecar_on_resize_patches_orientation_faces_and_marks_and_protects_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    fs::write(&path, jpeg_bytes(64, 48)).unwrap();
    let sidecar_xml = concat!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
        "<rdf:Description xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" ",
        "xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" ",
        "xmlns:xmpDM=\"http://ns.adobe.com/xmp/1.0/DynamicMedia/\" ",
        "xmlns:dc=\"http://purl.org/dc/elements/1.1/\" ",
        "xmlns:mwg-rs=\"http://www.metadataworkinggroup.com/schemas/regions/\" ",
        "xmlns:stArea=\"http://ns.adobe.com/xmp/sType/Area#\" ",
        "xmlns:stDim=\"http://ns.adobe.com/xmp/sType/Dimensions#\" ",
        "tiff:Orientation=\"6\" xmp:Rating=\"4\" xmp:Label=\"Red\" xmpDM:pick=\"1\">",
        "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">KeepTitle</rdf:li></rdf:Alt></dc:title>",
        "<mwg-rs:Regions rdf:parseType=\"Resource\"><mwg-rs:AppliedToDimensions stDim:w=\"64\" stDim:h=\"48\" stDim:unit=\"pixel\"/>",
        "<mwg-rs:RegionList><rdf:Bag><rdf:li rdf:parseType=\"Resource\"><mwg-rs:Type>Face</mwg-rs:Type><mwg-rs:Name>Alice</mwg-rs:Name>",
        "<mwg-rs:Area stArea:x=\"0.2\" stArea:y=\"0.3\" stArea:w=\"0.1\" stArea:h=\"0.2\" stArea:unit=\"normalized\"/></rdf:li></rdf:Bag></mwg-rs:RegionList>",
        "</mwg-rs:Regions>",
        "</rdf:Description></rdf:RDF></x:xmpmeta>"
    );
    fs::write(dir.path().join("photo.jpg.xmp"), sidecar_xml).unwrap();

    // 1. copy_sidecar = true, keep_metadata = false, clear_marks = false -> sidecar keeps rating & title, resets orientation to 1, rotates face region.
    let mut keep = options(ResizeMode::MaxSide, 32, OutputFormat::Jpeg);
    keep.keep_metadata = false;
    keep.copy_sidecar = true;
    keep.clear_marks = false;
    keep.suffix = "_keep".into();
    let out_keep = done(resize_photo(&path, &keep).unwrap()).0;
    let out_keep_xmp = dir.path().join("photo_keep.jpg.xmp");
    assert!(out_keep.is_file() && out_keep_xmp.is_file());
    let keep_meta = crate::exif::read_exif(&out_keep);
    assert_eq!(keep_meta.rating, 4);
    assert_eq!(keep_meta.color_flag, "red");
    assert_eq!(keep_meta.pick_flag, "picked");
    assert_eq!(keep_meta.title, "KeepTitle");
    let keep_str = fs::read_to_string(&out_keep_xmp).unwrap();
    assert!(keep_str.contains("tiff:Orientation=\"1\""), "{keep_str}");
    assert!(!keep_str.contains("x=\"0.2\""), "face x should be rotated for orientation 6: {keep_str}");

    // 2. clear_marks = true -> rating/label/pick stripped from copied sidecar, title kept.
    let mut cleared = options(ResizeMode::MaxSide, 32, OutputFormat::Jpeg);
    cleared.keep_metadata = false;
    cleared.copy_sidecar = true;
    cleared.clear_marks = true;
    cleared.suffix = "_clear".into();
    let out_clear = done(resize_photo(&path, &cleared).unwrap()).0;
    let clear_meta = crate::exif::read_exif(&out_clear);
    assert_eq!((clear_meta.rating, clear_meta.color_flag.as_str(), clear_meta.pick_flag.as_str()), (0, "none", "none"));
    assert_eq!(clear_meta.title, "KeepTitle");

    // 3. Compatible naming + existing sibling's photo_sib.xmp -> writes photo_sib.jpg.xmp instead of overwriting photo_sib.xmp.
    let sib_raw = dir.path().join("photo_sib.cr2");
    fs::write(&sib_raw, b"raw").unwrap();
    let sib_xmp = dir.path().join("photo_sib.xmp");
    fs::write(&sib_xmp, b"<x:xmpmeta>sibling</x:xmpmeta>").unwrap();
    let out_sib = dir.path().join("photo_sib.jpg");
    fs::write(&out_sib, jpeg_bytes(32, 24)).unwrap();
    let mut sib_opts = options(ResizeMode::MaxSide, 32, OutputFormat::Jpeg);
    sib_opts.keep_metadata = false;
    sib_opts.copy_sidecar = true;
    sib_opts.clear_marks = false;
    copy_patched_sidecar_with_naming(&path, &out_sib, &sib_opts, 1, 32, 24, true).unwrap();
    assert_eq!(fs::read(&sib_xmp).unwrap(), b"<x:xmpmeta>sibling</x:xmpmeta>");
    assert!(dir.path().join("photo_sib.jpg.xmp").is_file());
}
