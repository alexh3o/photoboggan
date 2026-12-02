//! Tests de non-régression de l'écriture XMP dans les conteneurs HEIC / HEIF (heif.rs).
//! Aucun vrai HEIC : un conteneur minimal est fabriqué à la main (ftyp, meta, mdat). Son image n'est pas décodable, ce qui est voulu :
//! le garde-fou « le résultat doit rester vérifiable par le décodeur » doit alors refuser la réécriture et laisser le fichier intact.

use super::*;

/// Boîte ISO BMFF : taille sur 32 bits, type, contenu.
fn bx(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn infe(id: u16, kind: &[u8; 4], content_type: &str) -> Vec<u8> {
    let mut payload = vec![2, 0, 0, 0];
    payload.extend_from_slice(&id.to_be_bytes());
    payload.extend_from_slice(&[0, 0]);
    payload.extend_from_slice(kind);
    payload.push(0); // nom vide
    if kind == b"mime" {
        payload.extend_from_slice(content_type.as_bytes());
        payload.push(0);
    }
    bx(b"infe", &payload)
}

/// HEIC minimal : image 1 (« hvc1 », données factices) et, si `xmp` est fourni, item 2 (XMP) rattaché à l'image par une référence `cdsc`.
fn synthetic_heif(xmp: Option<&str>) -> Vec<u8> {
    const IMAGE: &[u8] = b"FAKE-IMAGE-DATA!";
    let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1");
    let build = |image_offset: u32, xmp_offset: u32| {
        let mut items = vec![infe(1, b"hvc1", "")];
        if xmp.is_some() { items.push(infe(2, b"mime", "application/rdf+xml")); }
        let mut iinf = vec![0, 0, 0, 0];
        iinf.extend_from_slice(&(items.len() as u16).to_be_bytes());
        for item in &items { iinf.extend_from_slice(item); }

        let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00];
        iloc.extend_from_slice(&(items.len() as u16).to_be_bytes());
        for (id, offset, length) in std::iter::once((1u16, image_offset, IMAGE.len() as u32)).chain(xmp.map(|x| (2u16, xmp_offset, x.len() as u32))) {
            iloc.extend_from_slice(&id.to_be_bytes());
            iloc.extend_from_slice(&[0, 0, 0, 1]); // data_reference_index, extent_count
            iloc.extend_from_slice(&offset.to_be_bytes());
            iloc.extend_from_slice(&length.to_be_bytes());
        }

        let mut meta = vec![0, 0, 0, 0];
        meta.extend_from_slice(&bx(b"pitm", &[0, 0, 0, 0, 0, 1]));
        meta.extend_from_slice(&bx(b"iinf", &iinf));
        meta.extend_from_slice(&bx(b"iloc", &iloc));
        if xmp.is_some() {
            let mut cdsc = vec![0, 2, 0, 1, 0, 1]; // de l'item 2, vers 1 cible : l'item 1
            cdsc = bx(b"cdsc", &cdsc);
            meta.extend_from_slice(&bx(b"iref", &[&[0u8, 0, 0, 0][..], &cdsc].concat()));
        }
        bx(b"meta", &meta)
    };
    let meta_len = build(0, 0).len();
    let data_start = (ftyp.len() + meta_len + 8) as u32;
    let meta = build(data_start, data_start + IMAGE.len() as u32);
    let mut mdat = IMAGE.to_vec();
    if let Some(x) = xmp { mdat.extend_from_slice(x.as_bytes()); }
    [ftyp, meta, bx(b"mdat", &mdat)].concat()
}

const XMP: &str = "<?xpacket begin=\"\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?><x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"2\"/></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";

#[test]
fn xmp_is_read_from_a_synthetic_container() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.heic");
    fs::write(&path, synthetic_heif(Some(XMP))).unwrap();
    assert_eq!(read_xmp(&path).as_deref(), Some(XMP));
    fs::write(dir.path().join("b.heic"), synthetic_heif(None)).unwrap();
    assert_eq!(read_xmp(&dir.path().join("b.heic")), None);
}

#[test]
fn xmp_is_read_from_container_with_moov_box() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("with_moov.heic");
    let mut bytes = synthetic_heif(Some(XMP));
    bytes.extend_from_slice(&bx(b"moov", b""));
    fs::write(&path, &bytes).unwrap();
    assert!(parse(&bytes).is_some());
    assert_eq!(read_xmp(&path).as_deref(), Some(XMP));
}

#[test]
fn parse_rejects_forged_zero_size_iloc_without_oom() {
    let ftyp = bx(b"ftyp", b"heic\0\0\0\0mif1");
    let mut iinf = vec![0, 0, 0, 0, 0, 1];
    iinf.extend_from_slice(&infe(1, b"hvc1", ""));

    // Forge an iloc v0 with off_size = 0, len_size = 0, base_size = 0 and 2 items * 65535 extents (> MAX_ILOC_EXTENTS).
    let mut iloc = vec![0, 0, 0, 0, 0x00, 0x00, 0, 2];
    for id in [1u16, 2u16] {
        iloc.extend_from_slice(&id.to_be_bytes());
        iloc.extend_from_slice(&[0, 0]); // data_reference_index
        iloc.extend_from_slice(&u16::MAX.to_be_bytes()); // ext_count = 65535, 0 bytes per extent
    }

    let mut meta = vec![0, 0, 0, 0];
    meta.extend_from_slice(&bx(b"pitm", &[0, 0, 0, 0, 0, 1]));
    meta.extend_from_slice(&bx(b"iinf", &iinf));
    meta.extend_from_slice(&bx(b"iloc", &iloc));
    let bytes = [ftyp, bx(b"meta", &meta)].concat();
    assert!(parse(&bytes).is_none());
}

#[test]
fn read_item_rejects_item_exceeding_max_item_bytes() {
    let payload = vec![b'A'; 1024];
    let repeat = (MAX_ITEM_BYTES / payload.len()) + 2;
    let lay = Layout { iref: None, idat: None, primary: 1, infe: Vec::new(), locs: Vec::new() };
    let loc = Loc {
        id: 1,
        cm: 0,
        base: 0,
        extents: (0..repeat).map(|_| Extent { off: 0, len: payload.len() as u64 }).collect(),
    };
    assert!(read_item(&payload, &lay, &loc).is_none());
}

#[test]
fn box_walker_rejects_overflowing_sizes() {
    let ok = bx(b"free", b"1234");
    assert_eq!(children(&ok, 0, ok.len()).unwrap().len(), 1);
    let mut too_big = ok.clone();
    too_big[..4].copy_from_slice(&100u32.to_be_bytes());
    assert!(children(&too_big, 0, too_big.len()).is_none());
    let mut too_small = ok.clone();
    too_small[..4].copy_from_slice(&4u32.to_be_bytes());
    assert!(children(&too_small, 0, too_small.len()).is_none());
}

#[test]
fn heif_extensions_are_recognised() {
    for name in ["a.heic", "a.HEIF", "a.hif"] { assert!(is_heif_path(Path::new(name)), "{name}"); }
    assert!(!is_heif_path(Path::new("a.jpg")));
}
