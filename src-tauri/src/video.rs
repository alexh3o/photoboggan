//! Prise en charge des vidéos (.mp4, .mov, .avi, .mkv) : détection et extraction ponctuelle d'une image fixe.
//!
//! Aucune lecture n'est faite dans l'application : une vidéo n'est lue que par le lecteur multimédia par défaut de l'OS
//! (commande `open_video_externally` de main.rs). Le seul traitement vidéo est l'extraction d'une image pour la miniature
//! et l'aperçu, mise en cache en JPEG comme celle des photos (voir thumbnails.rs).
//!
//! Sources de l'image, dans cet ordre :
//! - Windows : la vignette du Shell (`IShellItemImageFactory`), la même que celle de l'Explorateur. Elle utilise les codecs déjà
//!   installés sur la machine : rien à distribuer avec l'application.
//! - Repli, toutes plateformes : `ffmpeg` s'il est installé et accessible dans le PATH (jamais distribué avec l'application).
//!
//! Si aucune des deux ne fournit d'image, la miniature reste absente : l'interface affiche alors la case avec son icône « Play ».

use std::path::Path;

/// Extensions de vidéos cataloguées (sans le point, en minuscules).
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "avi", "mkv"];

pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| VIDEO_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
}

/// Délai maximal de la miniature du Shell : un fournisseur de miniatures qui bloque (codec défaillant, partage injoignable) ne doit pas immobiliser
/// indéfiniment un fil de l'application ni un créneau de génération de l'interface.
#[cfg(windows)]
const SHELL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Image fixe d'une vidéo fournie par Windows (RGB, largeur, hauteur), au plus `max_side` px sur le grand côté
/// (Windows peut renvoyer plus grand : l'appelant réduit si besoin). Échoue si aucun codec n'est installé pour ce fichier, ou si Windows ne répond
/// pas à temps (l'appel Shell, resté bloqué, est alors abandonné dans son fil).
#[cfg(windows)]
pub fn system_thumbnail(path: &Path, max_side: usize) -> Result<(Vec<u8>, usize, usize), String> {
    let path = path.to_path_buf();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = sender.send(shell_thumbnail(&path, max_side)); });
    receiver.recv_timeout(SHELL_TIMEOUT).unwrap_or_else(|_| Err("Windows n'a pas fourni la miniature à temps".to_string()))
}

/// Appel Shell lui-même, dans le fil dédié de `system_thumbnail` (COM y est initialisé puis libéré).
#[cfg(windows)]
fn shell_thumbnail(path: &Path, max_side: usize) -> Result<(Vec<u8>, usize, usize), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};

    // Bitmap 32 bits (BGRA) du Shell -> RGB ; le bitmap est toujours libéré. L'alpha est ignoré (image de vidéo, donc opaque).
    unsafe fn bitmap_to_rgb(bitmap: HBITMAP) -> Result<(Vec<u8>, usize, usize), String> {
        let object = HGDIOBJ(bitmap.0);
        let mut info = BITMAP::default();
        let read = GetObjectW(object, std::mem::size_of::<BITMAP>() as i32, Some((&raw mut info).cast::<c_void>()));
        if read == 0 || info.bmWidth <= 0 || info.bmHeight == 0 {
            let _ = DeleteObject(object);
            return Err("Bitmap de miniature illisible".into());
        }
        let width = info.bmWidth as usize;
        let height = info.bmHeight.unsigned_abs() as usize;
        crate::thumbnails::check_pixel_count(width as u32, height as u32).map_err(|error| {
            let _ = DeleteObject(object);
            error
        })?;
        let byte_len = width.checked_mul(height).and_then(|pixels| pixels.checked_mul(4)).ok_or_else(|| {
            let _ = DeleteObject(object);
            "Bitmap de miniature trop grand".to_string()
        })?;
        let bi_height = i32::try_from(height).ok().and_then(i32::checked_neg).ok_or_else(|| {
            let _ = DeleteObject(object);
            "Dimensions de bitmap invalides".to_string()
        })?;
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: info.bmWidth,
                biHeight: bi_height, // negative height: top-down scanlines
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; byte_len];
        let device = GetDC(None);
        let lines = GetDIBits(device, bitmap, 0, height as u32, Some(bgra.as_mut_ptr().cast::<c_void>()), &raw mut header, DIB_RGB_COLORS);
        ReleaseDC(None, device);
        let _ = DeleteObject(object);
        if lines == 0 {
            return Err("Lecture des pixels de la miniature impossible".into());
        }
        let rgb: Vec<u8> = bgra.as_chunks::<4>().0.iter().flat_map(|pixel| [pixel[2], pixel[1], pixel[0]]).collect();
        Ok((rgb, width, height))
    }

    unsafe {
        // COM est initialisé par thread (les commandes asynchrones s'exécutent sur les threads du pool) ; on ne le libère que si c'est nous qui l'avons initialisé.
        let com_ready = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result: Result<(Vec<u8>, usize, usize), String> = (|| {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .map(|unit| if unit == u16::from(b'/') { u16::from(b'\\') } else { unit })
                .chain(std::iter::once(0))
                .collect();
            let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)
                .map_err(|error| format!("Fichier inconnu du Shell : {error}"))?;
            let side = max_side.clamp(64, 1024) as i32;
            // THUMBNAILONLY : si Windows n'a pas de vignette pour ce fichier (codec absent), on obtient une erreur et non une simple icône de fichier.
            let bitmap = factory
                .GetImage(SIZE { cx: side, cy: side }, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY)
                .map_err(|error| format!("Windows ne fournit pas de miniature pour ce fichier : {error}"))?;
            bitmap_to_rgb(bitmap)
        })();
        if com_ready {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn system_thumbnail(_path: &Path, _max_side: usize) -> Result<(Vec<u8>, usize, usize), String> {
    Err("Pas de miniature vidéo fournie par le système sur cette plateforme".into())
}

/// Error message when `ffmpeg` is not installed (normal case: not logged).
const FFMPEG_MISSING: &str = "ffmpeg introuvable";
/// Maximum duration of a single frame extraction.
const FFMPEG_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// Upper bound on a single JPEG frame read from `ffmpeg` stdout (32 MiB).
const MAX_FFMPEG_FRAME_BYTES: u64 = 32 * 1024 * 1024;

/// Runs `ffmpeg` at position `seek` (seconds), streaming a single JPEG frame directly over stdout (`pipe:1`)
/// with zero temporary disk files. Bounded to `MAX_FFMPEG_FRAME_BYTES`. The child process is always stopped before returning.
fn run_ffmpeg(source: &Path, seek: &str, timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut command = Command::new("ffmpeg");
    command
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-ss", seek, "-i"])
        .arg(source)
        .args(["-frames:v", "1", "-q:v", "3", "-f", "image2pipe", "-vcodec", "mjpeg", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound { FFMPEG_MISSING.to_string() } else { format!("ffmpeg impossible à lancer : {error}") }
    })?;
    // Drain stdout and stderr on dedicated threads so pipe buffers never deadlock the child process.
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.take(MAX_FFMPEG_FRAME_BYTES + 1).read_to_end(&mut bytes);
            let _ = stdout_tx.send(bytes);
        });
    }
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stderr.take(8192).read_to_string(&mut text);
            let _ = stderr_tx.send(text);
        });
    }
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("ffmpeg : délai dépassé".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    let messages = stderr_rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    let last_message = messages.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    if !status.success() { return Err(format!("ffmpeg a échoué ({status}) : {last_message}")); }
    let bytes = stdout_rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    if bytes.len() as u64 > MAX_FFMPEG_FRAME_BYTES {
        return Err("ffmpeg : image produite trop grande".to_string());
    }
    if bytes.len() > 4 && bytes.starts_with(&[0xff, 0xd8]) {
        Ok(bytes)
    } else {
        Err(format!("ffmpeg n'a produit aucune image {last_message}").trim_end().to_string())
    }
}

/// Extracts a still JPEG frame from a video using `ffmpeg` (if installed), streaming via `pipe:1` with no temp file.
/// Tries at 1 s first (skips black intros), then at 0 s for shorter videos.
pub fn ffmpeg_frame_jpeg(source: &Path) -> Result<Vec<u8>, String> {
    let mut last_error = String::new();
    for seek in ["1", "0"] {
        match run_ffmpeg(source, seek, FFMPEG_TIMEOUT) {
            Ok(bytes) => return Ok(bytes),
            Err(error) => {
                let missing = error == FFMPEG_MISSING;
                last_error = error;
                if missing { break; }
            }
        }
    }
    if last_error != FFMPEG_MISSING { eprintln!("Video frame extraction failed for {}: {last_error}", source.display()); }
    Err(last_error)
}
