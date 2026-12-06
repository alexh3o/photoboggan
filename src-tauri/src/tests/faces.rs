//! Tests of faces.rs: reading face regions from XMP packets (MWG written by `ExifTool` or Exiv2, Microsoft, priority, unnamed faces).
//! Database side: `tests/faces_db.rs`.

use super::*;

#[test]
fn reads_mwg_written_by_exiftool_as_top_left() {
    let xml = r"<rdf:Description rdf:about='' xmlns:mwg-rs='http://www.metadataworkinggroup.com/schemas/regions/' xmlns:stArea='http://ns.adobe.com/xmp/sType/Area#'>
  <mwg-rs:Regions rdf:parseType='Resource'><mwg-rs:RegionList><rdf:Bag><rdf:li rdf:parseType='Resource'>
   <mwg-rs:Area rdf:parseType='Resource'><stArea:h>0.2</stArea:h><stArea:unit>normalized</stArea:unit><stArea:w>0.1</stArea:w><stArea:x>0.5</stArea:x><stArea:y>0.4</stArea:y></mwg-rs:Area>
   <mwg-rs:Name>birdy</mwg-rs:Name><mwg-rs:Type>Face</mwg-rs:Type></rdf:li></rdf:Bag></mwg-rs:RegionList></mwg-rs:Regions></rdf:Description>";
    let regions = mwg_regions(xml);
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].name.as_deref(), Some("birdy"));
    assert!((regions[0].x - 0.45).abs() < 1e-9 && (regions[0].y - 0.3).abs() < 1e-9);
}

#[test]
fn reads_mwg_written_by_exiv2_in_attributes() {
    let xml = r#"<rdf:Description rdf:about="" xmlns:mwg-rs="http://www.metadataworkinggroup.com/schemas/regions/" xmlns:stArea="http://ns.adobe.com/xmp/sType/Area#" xmlns:x="adobe:ns:meta/">
  <mwg-rs:Regions rdf:parseType="Resource"><mwg-rs:RegionList><rdf:Bag>
   <rdf:li><rdf:Description mwg-rs:Name="Jean &amp; Co" mwg-rs:Type="Face"><mwg-rs:Area stArea:x="0.5" stArea:y="0.5" stArea:w="0.2" stArea:h="0.2" stArea:unit="normalized"/></rdf:Description></rdf:li>
   <rdf:li><rdf:Description mwg-rs:Type="Focus"><mwg-rs:Area stArea:x="0.5" stArea:y="0.5" stArea:w="0.2" stArea:h="0.2" stArea:unit="normalized"/></rdf:Description></rdf:li>
  </rdf:Bag></mwg-rs:RegionList></mwg-rs:Regions></rdf:Description>"#;
    let regions = mwg_regions(xml);
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].name.as_deref(), Some("Jean & Co"));
    assert!((regions[0].x - 0.4).abs() < 1e-9);
}

#[test]
fn reads_microsoft_rectangle_and_respects_priority() {
    let xml = r"<rdf:Description xmlns:MP='http://ns.microsoft.com/photo/1.2/' xmlns:MPRI='http://ns.microsoft.com/photo/1.2/t/RegionInfo#' xmlns:MPReg='http://ns.microsoft.com/photo/1.2/t/Region#'>
  <MP:RegionInfo rdf:parseType='Resource'><MPRI:Regions><rdf:Bag><rdf:li rdf:parseType='Resource'>
   <MPReg:PersonDisplayName>birdy</MPReg:PersonDisplayName><MPReg:Rectangle>0.71164, 0.242312, 0.099537, 0.144097</MPReg:Rectangle>
  </rdf:li></rdf:Bag></MPRI:Regions></MP:RegionInfo></rdf:Description>";
    let regions = mp_regions(xml);
    assert_eq!(regions.len(), 1);
    assert!((regions[0].x - 0.71164).abs() < 1e-9 && (regions[0].h - 0.144097).abs() < 1e-9);
    // Aucun MWG dans ce paquet : le format suivant (Microsoft) est retenu.
    assert_eq!(parse_regions(xml), regions);
}

#[test]
fn keeps_unnamed_faces() {
    let xml = r"<rdf:Description xmlns:mwg-rs='http://www.metadataworkinggroup.com/schemas/regions/' xmlns:stArea='http://ns.adobe.com/xmp/sType/Area#'>
  <mwg-rs:Regions rdf:parseType='Resource'><mwg-rs:RegionList><rdf:Bag><rdf:li rdf:parseType='Resource'>
   <mwg-rs:Area rdf:parseType='Resource'><stArea:h>0.2</stArea:h><stArea:w>0.1</stArea:w><stArea:x>0.5</stArea:x><stArea:y>0.4</stArea:y></mwg-rs:Area>
   <mwg-rs:Type>Face</mwg-rs:Type></rdf:li></rdf:Bag></mwg-rs:RegionList></mwg-rs:Regions></rdf:Description>";
    let regions = mwg_regions(xml);
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].name, None);
}

fn write_synthetic_jpeg(path: &std::path::Path, width: usize, height: usize, fill: impl Fn(usize, usize) -> [u8; 3]) {
    let mut rgb = vec![0u8; width * height * 3];
    for y in 0..height {
        for x in 0..width {
            let color = fill(x, y);
            let idx = (y * width + x) * 3;
            rgb[idx..idx + 3].copy_from_slice(&color);
        }
    }
    let encoder = jpeg_encoder::Encoder::new_file(path, 95).expect("create synthetic jpeg");
    encoder.encode(&rgb, width as u16, height as u16, jpeg_encoder::ColorType::Rgb).expect("encode synthetic jpeg");
}

fn parse_crop_packets(bytes: &[u8]) -> Vec<(i64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 12 <= bytes.len() {
        let id = i64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let len = u32::from_le_bytes(bytes[offset + 8..offset + 12].try_into().unwrap()) as usize;
        offset += 12;
        assert!(offset + len <= bytes.len(), "truncated crop packet");
        out.push((id, bytes[offset..offset + len].to_vec()));
        offset += len;
    }
    assert_eq!(offset, bytes.len(), "trailing bytes in crop response");
    out
}

#[test]
fn render_face_crops_batches_multiple_faces_and_respects_min_useful_side() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("group.jpg");
    write_synthetic_jpeg(&photo, 800, 600, |x, _y| if x < 400 { [220, 40, 40] } else { [40, 60, 220] });

    let specs = vec![
        FaceCropSpec { id: 10, x: 0.1, y: 0.2, w: 0.15, h: 0.2, active: true, min_useful_side: 40 },
        FaceCropSpec { id: 11, x: 0.7, y: 0.3, w: 0.12, h: 0.16, active: false, min_useful_side: 40 },
        FaceCropSpec { id: 12, x: 0.1, y: 0.2, w: 0.15, h: 0.2, active: true, min_useful_side: 500 },
    ];
    let packed = render_face_crops_bytes(&photo, None, 1, 800, 600, 120, &specs).unwrap();
    let packets = parse_crop_packets(&packed);
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0].0, 10);
    assert_eq!(packets[1].0, 11);

    for (_, jpeg) in &packets {
        let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(jpeg));
        decoder.read_info().unwrap();
        let info = decoder.info().unwrap();
        assert_eq!(info.width, info.height);
        assert!(info.width <= 120);
    }
}

#[test]
fn render_face_crops_applies_orientation_6_to_crop() {
    let dir = tempfile::tempdir().unwrap();
    let photo = dir.path().join("rotated.jpg");
    // Stored frame (800x600): bright red marker in the top-left of the face region, dark blue elsewhere.
    write_synthetic_jpeg(&photo, 800, 600, |x, y| {
        if (150..250).contains(&x) && (150..200).contains(&y) {
            [240, 20, 20]
        } else {
            [20, 30, 180]
        }
    });

    let specs = vec![FaceCropSpec {
        id: 42,
        x: 150.0 / 800.0,
        y: 150.0 / 600.0,
        w: 100.0 / 800.0,
        h: 100.0 / 600.0,
        active: true,
        min_useful_side: 20,
    }];
    let packed = render_face_crops_bytes(&photo, None, 6, 800, 600, 120, &specs).unwrap();
    let packets = parse_crop_packets(&packed);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].0, 42);

    let mut decoder = jpeg_decoder::Decoder::new(std::io::Cursor::new(&packets[0].1));
    let rgb = decoder.decode().unwrap();
    let info = decoder.info().unwrap();
    let (w, h) = (info.width as usize, info.height as usize);
    // Stored top half of the face (red) rotates 90 deg clockwise under orientation 6 -> right half of the upright crop.
    let sample = |px: usize, py: usize| -> [u8; 3] {
        let idx = (py * w + px) * 3;
        [rgb[idx], rgb[idx + 1], rgb[idx + 2]]
    };
    let right_mid = sample(w * 3 / 4, h / 2);
    let left_mid = sample(w / 4, h / 2);
    assert!(right_mid[0] > right_mid[2] + 80, "expected red on right half after orientation 6, got {right_mid:?}");
    assert!(left_mid[2] > left_mid[0] + 80, "expected blue on left half after orientation 6, got {left_mid:?}");
}

#[test]
fn render_face_crops_ignores_png_and_webp_without_reading() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("missing.png");
    let webp = dir.path().join("missing.webp");
    let specs = vec![FaceCropSpec { id: 1, x: 0.2, y: 0.2, w: 0.2, h: 0.2, active: true, min_useful_side: 10 }];
    assert!(render_face_crops_bytes(&png, None, 1, 800, 600, 120, &specs).unwrap().is_empty());
    assert!(render_face_crops_bytes(&webp, None, 1, 800, 600, 120, &specs).unwrap().is_empty());
}
