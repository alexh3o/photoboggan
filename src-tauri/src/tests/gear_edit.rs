use super::*;
use crate::test_support::{insert_photo, jpeg_bytes, png_bytes, temp_catalog, with_segment};
use std::sync::Mutex;

static GEAR_PRIORITY_TEST_LOCK: Mutex<()> = Mutex::new(());

struct GearPriorityGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Drop for GearPriorityGuard {
    fn drop(&mut self) {
        let _ = exif::set_read_priority("lens", &exif::LENS_SOURCE_IDS.map(str::to_string));
        let _ = exif::set_read_priority("camera", &exif::CAMERA_SOURCE_IDS.map(str::to_string));
        let _ = exif::set_read_priority("focalLength", &exif::FOCAL_SOURCE_IDS.map(str::to_string));
    }
}

fn default_gear_priority_guard() -> GearPriorityGuard {
    GearPriorityGuard {
        _lock: GEAR_PRIORITY_TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
    }
}

fn xmp_app1(body: &str) -> Vec<u8> {
    let packet = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
        <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\
        <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
        <rdf:Description rdf:about=\"\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\" xmlns:aux=\"http://ns.adobe.com/exif/1.0/aux/\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\">{body}</rdf:Description>\
        </rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
    );
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(packet.as_bytes());
    payload
}

#[test]
fn parses_and_formats_focal_lengths_and_rejects_zero() {
    assert_eq!(exif::parse_focal_mm("50"), Some(50.0));
    assert_eq!(exif::parse_focal_mm("50 mm"), Some(50.0));
    assert_eq!(exif::parse_focal_mm("50/1"), Some(50.0));
    assert_eq!(exif::parse_focal_mm("245/10"), Some(24.5));
    assert_eq!(exif::parse_focal_mm("24,5 mm"), Some(24.5));
    assert_eq!(exif::parse_focal_mm("0"), None);
    assert_eq!(exif::parse_focal_mm("0/1"), None);
    assert_eq!(exif::parse_focal_mm("0 mm"), None);
    assert_eq!(exif::parse_focal_mm("-35"), None);
    assert_eq!(exif::parse_focal_mm("abc"), None);

    assert_eq!(exif::format_focal_mm(50.0), "50 mm");
    assert_eq!(exif::format_focal_mm(24.5), "24.5 mm");
    assert_eq!(exif::format_focal_mm(4.25), "4.25 mm");
    assert_eq!(exif::format_focal_exiftool(50.0), "50");
    assert_eq!(exif::format_focal_exiftool(24.5), "24.5");
}

#[test]
fn reads_xmp_camera_lens_and_focal_and_respects_priority() {
    let _guard = default_gear_priority_guard();
    let dir = tempfile::tempdir().expect("temp dir");
    let photo_path = dir.path().join("sample.jpg");
    let app1 = xmp_app1(
        "<tiff:Make>Leica</tiff:Make>\
         <tiff:Model>M11</tiff:Model>\
         <exifEX:LensModel>Voigtländer Nokton 40mm f/1.2</exifEX:LensModel>\
         <aux:Lens>40mm F1.2</aux:Lens>\
         <exif:FocalLength>40/1</exif:FocalLength>",
    );
    fs::write(&photo_path, with_segment(&jpeg_bytes(8, 8), 0xe1, &app1)).expect("write jpeg");

    let meta = exif::read_exif(&photo_path);
    assert_eq!(meta.manufacturer, "Leica");
    assert_eq!(meta.camera_model, "M11");
    assert_eq!(meta.lens_model, "Voigtländer Nokton 40mm f/1.2");
    assert_eq!(meta.focal_length, "40 mm");

    exif::set_read_priority(
        "lens",
        &["xmp-aux".to_string(), "xmp-exifex".to_string(), "exif".to_string()],
    )
    .expect("set lens priority");
    let meta_aux_first = exif::read_exif(&photo_path);
    assert_eq!(meta_aux_first.lens_model, "40mm F1.2");
}

#[test]
fn gear_mismatch_checks_all_fields_by_mode() {
    let mut meta = ExifMetadata::default();
    meta.lens_sources[0] = Some("FE 35mm F1.4 GM".to_string());
    meta.lens_sources[1] = Some("FE 35mm F1.4 GM".to_string());
    meta.camera_make_sources[0] = Some("SONY".to_string());
    meta.camera_model_sources[0] = Some("ILCE-7M4".to_string());
    meta.focal_sources[0] = Some("35 mm".to_string());

    let update = MetadataUpdate {
        camera_make: Some("SONY".to_string()),
        camera_model: Some("ILCE-7M4".to_string()),
        lens: Some("FE 35mm F1.4 GM".to_string()),
        focal_length: Some("35".to_string()),
        ..Default::default()
    };

    assert_eq!(exif::gear_mismatch_for_mode(&update, &meta, false), None);
    assert!(exif::gear_mismatch_for_mode(&update, &meta, true).is_some());

    meta.lens_sources[2] = Some("FE 35mm F1.4 GM".to_string());
    meta.camera_make_sources[1] = Some("SONY".to_string());
    meta.camera_model_sources[1] = Some("ILCE-7M4".to_string());
    meta.focal_sources[1] = Some("35 mm".to_string());
    assert_eq!(exif::gear_mismatch_for_mode(&update, &meta, true), None);

    let clear = MetadataUpdate {
        camera_make: Some(String::new()),
        camera_model: Some(String::new()),
        lens: Some(String::new()),
        focal_length: Some(String::new()),
        ..Default::default()
    };
    assert!(exif::gear_mismatch_for_mode(&clear, &meta, false).is_some());
    meta.lens_sources = [None, None, None];
    meta.camera_make_sources = [None, None];
    meta.camera_model_sources = [None, None];
    meta.focal_sources = [None, None];
    assert_eq!(exif::gear_mismatch_for_mode(&clear, &meta, true), None);
}

#[test]
fn video_reads_camera_lens_and_focal_from_sidecar() {
    let dir = tempfile::tempdir().expect("temp dir");
    let video_path = dir.path().join("clip.mp4");
    fs::write(&video_path, b"not a real mp4").expect("write video");
    fs::write(
        dir.path().join("clip.mp4.xmp"),
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\">\
         <tiff:Make>SONY</tiff:Make><tiff:Model>FX3</tiff:Model>\
         <exifEX:LensModel>Sigma 35mm F1.4</exifEX:LensModel><exif:FocalLength>35/1</exif:FocalLength>\
         </rdf:Description></rdf:RDF></x:xmpmeta>",
    )
    .expect("write video sidecar");

    let meta = exif::read_exif(&video_path);
    assert_eq!(meta.manufacturer, "SONY");
    assert_eq!(meta.camera_model, "FX3");
    assert_eq!(meta.lens_model, "Sigma 35mm F1.4");
    assert_eq!(meta.focal_length, "35 mm");
}

#[test]
fn get_gear_suggestions_lists_camera_lens_and_focal_without_zero() {
    let (_dir, pool) = temp_catalog();
    let conn = pool.get().expect("conn");
    let id1 = insert_photo(&conn, "C:/p/1.jpg");
    let id2 = insert_photo(&conn, "C:/p/2.jpg");
    let id3 = insert_photo(&conn, "C:/p/3.jpg");
    let id4 = insert_photo(&conn, "C:/p/4.jpg");
    conn.execute(
        "UPDATE photos SET manufacturer = 'Canon', camera_model = 'EOS R5', lens_model = 'Helios 44-2', focal_length = '58 mm' WHERE id IN (?1, ?2)",
        params![id1, id2],
    ).unwrap();
    conn.execute(
        "UPDATE photos SET manufacturer = 'Nikon', camera_model = 'Z6', lens_model = 'Nikkor 50mm f/1.8', focal_length = '58.0 mm' WHERE id = ?1",
        params![id3],
    ).unwrap();
    conn.execute(
        "UPDATE photos SET manufacturer = '', camera_model = '', lens_model = '', focal_length = '0 mm' WHERE id = ?1",
        params![id4],
    ).unwrap();

    let lens = list_gear_suggestions_in(&conn, "lens").unwrap();
    assert_eq!(lens.items.len(), 2);
    assert_eq!(lens.items[0].name, "Helios 44-2");
    assert_eq!(lens.items[0].count, 2);

    let camera = list_gear_suggestions_in(&conn, "camera").unwrap();
    assert_eq!(camera.makes.len(), 2);
    assert_eq!(camera.items[0].name, "EOS R5");
    assert_eq!(camera.items[0].make.as_deref(), Some("Canon"));

    let focal = list_gear_suggestions_in(&conn, "focal").unwrap();
    assert_eq!(focal.items.len(), 1);
    assert_eq!(focal.items[0].name, "58 mm");
    assert_eq!(focal.items[0].count, 3);
}

#[test]
fn inspect_gear_reports_targets_and_sidecar_keys() {
    let (dir, pool) = temp_catalog();
    let jpg_path = dir.path().join("a.jpg");
    let png_path = dir.path().join("b.png");
    let mp4_path = dir.path().join("c.mp4");
    fs::write(&jpg_path, jpeg_bytes(8, 8)).unwrap();
    fs::write(&png_path, png_bytes(8, 8)).unwrap();
    fs::write(&mp4_path, b"video").unwrap();

    let conn = pool.get().unwrap();
    let id_jpg = insert_photo(&conn, &jpg_path.to_string_lossy());
    let id_png = insert_photo(&conn, &png_path.to_string_lossy());
    let id_mp4 = insert_photo(&conn, &mp4_path.to_string_lossy());

    let info = inspect_gear_in(&conn, &[id_jpg, id_png, id_mp4]).expect("inspect");
    assert_eq!(info.len(), 3);
    assert_eq!(info[0].write_target, "file");
    assert!(info[0].sidecar_key.is_none());
    assert_eq!(info[1].write_target, "sidecar");
    assert!(info[1].sidecar_key.is_some());
    assert_eq!(info[2].write_target, "sidecar");
    assert!(info[2].sidecar_key.is_some());
}

#[test]
#[ignore = "modifies global sidecar setting; run with --test-threads=1"]
fn shared_sidecar_gear_conflict_is_reported() {
    let _guard = crate::exiftool::test_sidecar_settings(false, true, false);

    let (dir, pool) = temp_catalog();
    let raw_path = dir.path().join("IMG_001.CR2");
    let png_path = dir.path().join("IMG_001.PNG");
    fs::write(&raw_path, b"raw").unwrap();
    fs::write(&png_path, png_bytes(8, 8)).unwrap();

    let conn = pool.get().unwrap();
    let id_raw = insert_photo(&conn, &raw_path.to_string_lossy());
    let id_png = insert_photo(&conn, &png_path.to_string_lossy());
    drop(conn);

    fn noop_write(_: &str, _: &std::sync::MutexGuard<'static, ()>, _: &MetadataUpdate) -> std::io::Result<()> {
        Ok(())
    }

    let cache_dirs = crate::ImageCacheDirs {
        thumbnails: dir.path().join("thumbs"),
        raw_previews: dir.path().join("previews"),
    };
    let result = run_apply_with(
        None,
        &pool,
        &cache_dirs,
        vec![
            GearChangeItem { photo_id: id_raw, camera_make: None, camera_model: None, lens: Some("Lens A".to_string()), focal_length: None },
            GearChangeItem { photo_id: id_png, camera_make: None, camera_model: None, lens: Some("Lens B".to_string()), focal_length: None },
        ],
        None,
        None,
        noop_write,
    )
    .expect("run apply");

    assert!(result.updated.is_empty());
    assert_eq!(result.failed.len(), 2);
    assert!(result.failed.iter().all(|f| f.error == "shared_sidecar_gear_conflict"));
}
