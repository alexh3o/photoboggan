//! Metadata writing via `ExifTool` (<https://exiftool.org>).
//!
//! Executable, in order: user-chosen path in Settings, bundled version (`exiftool` folder in app resources,
//! see scripts/fetch-exiftool.mjs), then `exiftool` from PATH. Windows: official distribution with embedded Perl
//! (`exiftool.exe`); Linux / macOS: pure Perl distribution, launched by the system `perl`.
//!
//! Persistent processes (`-stay_open True -@ -`): started on demand (up to `MAX_PROCESSES`, matching parallel writes
//! in keywords.rs), stopped after `IDLE_TIMEOUT` of inactivity and on app shutdown. `ExifTool` writes to a temporary file
//! then replaces the original (`-overwrite_original`): never writes in place. Verification read-back is done by the caller.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// Nombre maximal de processus `ExifTool` simultanés.
const MAX_PROCESSES: usize = 3;
/// Un processus inutilisé depuis ce délai est arrêté.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
/// Délai maximal d'une commande (gros fichier sur disque lent) : au-delà, le processus est tué et l'écriture comptée en échec.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
/// Délai maximal de `exiftool -ver` lors de la détection.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Minimum `ExifTool` version required (mature HEIC, XMP, and UTF-8 support; bundled is 13.59).
const MIN_VERSION: (u32, u32) = (12, 0);
const MIN_VERSION_STR: &str = "12.00";

// ---------------------------------------------------------------------------
// Réglages (envoyés par l'interface au démarrage et à chaque changement)
// ---------------------------------------------------------------------------

struct Settings {
    custom_path: Option<PathBuf>,
}

static SETTINGS: RwLock<Settings> = RwLock::new(Settings { custom_path: None });
static SIDECAR_ONLY: AtomicBool = AtomicBool::new(false);
static COMPATIBLE_SIDECAR_NAMING: AtomicBool = AtomicBool::new(false);
static TRASH_MIGRATED_SIDECAR: AtomicBool = AtomicBool::new(false);
/// Dossier de la version embarquée (`<ressources>/exiftool`), fixé au démarrage.
static BUNDLED_DIR: OnceLock<PathBuf> = OnceLock::new();
/// Exécutable détecté (ou raison de l'échec), gardé jusqu'au prochain changement de réglage ou à la prochaine demande d'état.
static LAUNCHER: Mutex<Option<Result<Launcher, String>>> = Mutex::new(None);

/// Returns true when metadata writes must go to XMP sidecar files only (never modifying JPEG/HEIC files).
pub fn sidecar_only() -> bool {
    SIDECAR_ONLY.load(Ordering::Relaxed)
}

/// Returns true when new sidecars should use `photo.xmp` (compatible naming) instead of `photo.ext.xmp`.
pub fn compatible_sidecar_naming() -> bool {
    COMPATIBLE_SIDECAR_NAMING.load(Ordering::Relaxed)
}

/// Returns true when an old unshared sidecar should be moved to the OS trash after migrating to the other naming format.
pub fn trash_migrated_sidecar() -> bool {
    TRASH_MIGRATED_SIDECAR.load(Ordering::Relaxed)
}

#[cfg(test)]
pub(crate) struct SidecarSettingsGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_sidecar_only: bool,
    prev_compatible: bool,
    prev_trash: bool,
}

#[cfg(test)]
impl Drop for SidecarSettingsGuard {
    fn drop(&mut self) {
        SIDECAR_ONLY.store(self.prev_sidecar_only, Ordering::SeqCst);
        COMPATIBLE_SIDECAR_NAMING.store(self.prev_compatible, Ordering::SeqCst);
        TRASH_MIGRATED_SIDECAR.store(self.prev_trash, Ordering::SeqCst);
    }
}

#[cfg(test)]
pub(crate) fn test_sidecar_settings(
    sidecar_only: bool,
    compatible_naming: bool,
    trash_migrated: bool,
) -> SidecarSettingsGuard {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    let guard = TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let prev_sidecar_only = SIDECAR_ONLY.swap(sidecar_only, Ordering::SeqCst);
    let prev_compatible = COMPATIBLE_SIDECAR_NAMING.swap(compatible_naming, Ordering::SeqCst);
    let prev_trash = TRASH_MIGRATED_SIDECAR.swap(trash_migrated, Ordering::SeqCst);
    SidecarSettingsGuard {
        _lock: guard,
        prev_sidecar_only,
        prev_compatible,
        prev_trash,
    }
}

/// À appeler au démarrage avec le dossier des ressources de l'application.
pub fn init(resource_dir: Option<PathBuf>) {
    if let Some(dir) = resource_dir {
        let _ = BUNDLED_DIR.set(dir.join("exiftool"));
    }
}

/// Sets the user-chosen `ExifTool` executable path (empty/None = auto-detect) and sidecar options.
/// Changing the custom path stops running processes and triggers detection on the next write.
#[tauri::command]
pub fn set_metadata_writer(
    custom_path: Option<String>,
    sidecar_only: Option<bool>,
    sidecar_naming: Option<String>,
    trash_migrated_sidecar: Option<bool>,
) -> Result<(), String> {
    if let Some(enabled) = sidecar_only {
        SIDECAR_ONLY.store(enabled, Ordering::Relaxed);
    }
    if let Some(naming) = sidecar_naming {
        COMPATIBLE_SIDECAR_NAMING.store(naming == "compatible", Ordering::Relaxed);
    }
    if let Some(trash) = trash_migrated_sidecar {
        TRASH_MIGRATED_SIDECAR.store(trash, Ordering::Relaxed);
    }
    let custom_path = custom_path.map(|path| path.trim().to_string()).filter(|path| !path.is_empty()).map(PathBuf::from);
    {
        let mut settings = SETTINGS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if settings.custom_path == custom_path { return Ok(()); }
        settings.custom_path = custom_path;
    }
    *lock(&LAUNCHER) = None;
    shutdown();
    Ok(())
}

/// État affiché dans les Paramètres.
#[derive(serde::Serialize)]
pub struct ExifToolStatus {
    /// `ExifTool` trouvé et fonctionnel.
    pub available: bool,
    /// Origine de l'exécutable : « custom », « bundled » ou « path ».
    pub source: Option<&'static str>,
    pub path: Option<String>,
    pub version: Option<String>,
    /// Raison de l'échec de la détection.
    pub error: Option<String>,
}

/// Détecte `ExifTool` à nouveau (l'utilisateur a pu l'installer entre-temps) et renvoie son état.
#[tauri::command(async)]
pub fn get_exiftool_status() -> ExifToolStatus {
    *lock(&LAUNCHER) = None;
    match launcher() {
        Ok(found) => ExifToolStatus {
            available: true,
            source: Some(found.source),
            path: Some(found.display_path()),
            version: Some(found.version),
            error: None,
        },
        Err(error) => ExifToolStatus { available: false, source: None, path: None, version: None, error: Some(error) },
    }
}

/// Démarre un processus à l'avance (premier mot-clé modifié), pour que « Appliquer » ne paie pas le démarrage d'`ExifTool`.
/// Sans effet en mode interne ou si un processus tourne déjà.
#[tauri::command]
pub fn exiftool_prewarm() {
    static PREWARMING: AtomicBool = AtomicBool::new(false);
    if lock(&POOL).running > 0 || PREWARMING.swap(true, Ordering::SeqCst) { return; }
    std::thread::spawn(|| {
        match launcher().and_then(|found| acquire(&found)) {
            Ok(process) => release(process, true),
            Err(error) => eprintln!("ExifTool prewarm failed: {error}"),
        }
        PREWARMING.store(false, Ordering::SeqCst);
    });
}

// ---------------------------------------------------------------------------
// Détection de l'exécutable
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Launcher {
    program: PathBuf,
    /// Arguments placés avant ceux d'`ExifTool` (le script, quand il est lancé par `perl`).
    prefix: Vec<OsString>,
    source: &'static str,
    version: String,
}

impl Launcher {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.prefix);
        hide_console_window(&mut command);
        command
    }

    fn display_path(&self) -> String {
        match self.prefix.first() {
            Some(script) => format!("{} {}", self.program.display(), PathBuf::from(script).display()),
            None => self.program.display().to_string(),
        }
    }
}

/// Windows : pas de fenêtre de console pour `ExifTool` (application sans console). Sans effet ailleurs.
#[cfg(windows)]
fn hide_console_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console_window(_command: &mut Command) {}

/// Windows : lie le processus `ExifTool` à la vie de l'application (objet Job « `KILL_ON_JOB_CLOSE` »). Si l'application s'arrête sans passer par
/// `shutdown` (processus tué, Ctrl+C du mode dev, plantage), Windows ferme le Job et tue `ExifTool` : sinon `exiftool.exe` (mode -`stay_open`)
/// survit, verrouille le dossier `exiftool` de `target` et fait échouer la compilation suivante. Au mieux : un échec est ignoré. Sans effet ailleurs.
#[cfg(windows)]
fn bind_to_app_lifetime(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    // Un seul Job pour toute l'application, jamais fermé explicitement : sa fermeture est celle du processus. Poignée gardée en usize (Sync).
    static JOB: OnceLock<Option<usize>> = OnceLock::new();
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast::<std::ffi::c_void>(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(job.0 as usize)
    });
    if let Some(job) = job {
        let assigned = unsafe { AssignProcessToJobObject(HANDLE(*job as *mut std::ffi::c_void), HANDLE(child.as_raw_handle())) };
        if let Err(error) = assigned { eprintln!("ExifTool not bound to the application lifetime: {error}"); }
    } else {
        eprintln!("ExifTool not bound to the application lifetime: Job object unavailable");
    }
}

#[cfg(not(windows))]
fn bind_to_app_lifetime(_child: &Child) {}

/// Exécutable à utiliser (détecté une fois, puis gardé).
fn launcher() -> Result<Launcher, String> {
    let mut cached = lock(&LAUNCHER);
    if let Some(result) = cached.as_ref() { return result.clone(); }
    let result = detect();
    *cached = Some(result.clone());
    result
}

fn detect() -> Result<Launcher, String> {
    let custom_path = SETTINGS.read().unwrap_or_else(std::sync::PoisonError::into_inner).custom_path.clone();
    // Chemin choisi par l'utilisateur : il est le seul essayé (choix explicite, pas de bascule silencieuse sur une autre version).
    if let Some(path) = custom_path {
        return probe(path.clone(), Vec::new(), "custom").map_err(|error| format!("ExifTool introuvable au chemin choisi ({}) : {error}", path.display()));
    }
    let mut reasons: Vec<String> = Vec::new();
    if let Some(dir) = BUNDLED_DIR.get() {
        let candidate = if cfg!(windows) {
            let exe = dir.join("exiftool.exe");
            exe.is_file().then(|| (exe, Vec::new()))
        } else {
            let script = dir.join("exiftool");
            script.is_file().then(|| (PathBuf::from("perl"), vec![script.into_os_string()]))
        };
        match candidate {
            Some((program, prefix)) => match probe(program, prefix, "bundled") {
                Ok(found) => return Ok(found),
                Err(error) => reasons.push(format!("version embarquée : {error}")),
            },
            None => reasons.push("version embarquée absente".to_string()),
        }
    }
    match probe(PathBuf::from("exiftool"), Vec::new(), "path") {
        Ok(found) => Ok(found),
        Err(error) => {
            reasons.push(format!("PATH : {error}"));
            #[cfg(target_os = "macos")]
            for candidate in ["/opt/homebrew/bin/exiftool", "/usr/local/bin/exiftool"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    match probe(path, Vec::new(), "path") {
                        Ok(found) => return Ok(found),
                        Err(err) => reasons.push(format!("{candidate} : {err}")),
                    }
                }
            }
            Err(format!("ExifTool introuvable ({})", reasons.join(" ; ")))
        }
    }
}

/// Parses an `ExifTool` `-ver` output (e.g. `"12.00"`, `"13.59"`, `"12.76a"`) into `(major, minor)`.
pub(crate) fn parse_version(raw: &str) -> Option<(u32, u32)> {
    let trimmed = raw.trim();
    let (major_str, rest) = trimmed.split_once('.')?;
    if major_str.is_empty() || !major_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let minor_digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if minor_digits.is_empty() {
        return None;
    }
    let major = major_str.parse::<u32>().ok()?;
    let minor = minor_digits.parse::<u32>().ok()?;
    Some((major, minor))
}

/// Lance `exiftool -ver` : renvoie l'exécutable avec sa version, ou la raison de l'échec (programme ou `perl` absent, version trop ancienne, réponse inattendue…).
fn probe(program: PathBuf, prefix: Vec<OsString>, source: &'static str) -> Result<Launcher, String> {
    let mut found = Launcher { program, prefix, source, version: String::new() };
    let mut command = found.command();
    command.arg("-ver").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            if found.prefix.is_empty() { "programme absent".to_string() } else { "perl introuvable".to_string() }
        } else {
            error.to_string()
        }
    })?;
    // La sortie est lue par un fil dédié ; le processus reste ici pour pouvoir être tué si le délai est dépassé.
    let stdout = child.stdout.take().ok_or_else(|| "flux indisponible".to_string())?;
    let (text_sender, text_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stdout).take(1024).read_to_string(&mut text);
        let _ = text_sender.send(text);
    });
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("pas de réponse".to_string());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        }
    };
    // Un processus fils qui garderait le tube ouvert ne doit pas bloquer la détection : la lecture est attendue au plus quelques secondes.
    let version = text_receiver.recv_timeout(Duration::from_secs(2)).unwrap_or_default().trim().to_string();
    let Some(parsed) = status.success().then(|| parse_version(&version)).flatten() else {
        return Err("réponse inattendue".to_string());
    };
    if parsed < MIN_VERSION {
        return Err(format!("version {version} trop ancienne (minimum requis : {MIN_VERSION_STR})"));
    }
    found.version = version;
    Ok(found)
}

// ---------------------------------------------------------------------------
// Processus persistants
// ---------------------------------------------------------------------------

struct Process {
    child: Child,
    stdin: ChildStdin,
    /// Lignes de la sortie standard et de la sortie d'erreur, lues par deux fils dédiés (pas de blocage si l'une se remplit).
    stdout: Receiver<String>,
    stderr: Receiver<String>,
    next_id: u32,
    /// Génération du pool à la création : un processus d'une génération dépassée (réglage changé) est arrêté quand il est rendu.
    generation: u64,
}

fn spawn_line_reader(stream: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if sender.send(String::from_utf8_lossy(&line).trim_end().to_string()).is_err() { break; }
                }
            }
        }
    });
    receiver
}

impl Process {
    fn start(found: &Launcher, generation: u64) -> Result<Process, String> {
        let mut command = found.command();
        // Filenames are passed in UTF-8 (required on Windows for accented names). -ec: written values are
        // C-escaped (see assign), allowing line breaks inside a line-by-line argument stream.
        command
            .args(["-stay_open", "True", "-@", "-", "-common_args", "-charset", "filename=UTF8", "-ec"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| format!("Démarrage d'ExifTool impossible : {error}"))?;
        bind_to_app_lifetime(&child);
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            return Err("Démarrage d'ExifTool impossible : flux indisponibles".to_string());
        };
        Ok(Process { child, stdin, stdout: spawn_line_reader(stdout), stderr: spawn_line_reader(stderr), next_id: 1, generation })
    }

    /// Executes one command (one argument per line) and returns (stdout, stderr). On failure, the process must not be reused.
    fn execute(&mut self, args: &[String]) -> Result<(String, String), String> {
        let id = self.next_id;
        self.next_id += 1;
        let ready = format!("{{ready{id}}}");
        let mut input = String::new();
        for arg in args {
            input.push_str(arg);
            input.push('\n');
        }
        // -echo4 writes the marker to stderr once the command is processed so both streams can be read up to the same marker.
        input.push_str(&format!("-echo4\n{ready}\n-execute{id}\n"));
        self.stdin.write_all(input.as_bytes()).and_then(|()| self.stdin.flush()).map_err(|error| format!("ExifTool ne répond plus : {error}"))?;
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        let stdout = read_until_marker(&self.stdout, &ready, deadline)?;
        let stderr = read_until_marker(&self.stderr, &ready, deadline)?;
        Ok((stdout, stderr))
    }

    /// Demande à `ExifTool` de se terminer ; le tue s'il ne l'a pas fait après quelques secondes.
    fn stop(mut self) {
        let _ = self.stdin.write_all(b"-stay_open\nFalse\n").and_then(|()| self.stdin.flush());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() { return; }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_until_marker(lines: &Receiver<String>, marker: &str, deadline: Instant) -> Result<String, String> {
    let mut text = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(remaining) {
            Ok(line) if line == marker => return Ok(text),
            Ok(line) => {
                text.push_str(&line);
                text.push('\n');
            }
            Err(RecvTimeoutError::Timeout) => return Err("ExifTool ne répond pas (délai dépassé)".to_string()),
            Err(RecvTimeoutError::Disconnected) => return Err("ExifTool s'est arrêté de façon inattendue".to_string()),
        }
    }
}

struct Pool {
    idle: Vec<Process>,
    /// Processus existants, au travail ou au repos.
    running: usize,
    last_used: Option<Instant>,
    generation: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool { idle: Vec::new(), running: 0, last_used: None, generation: 0 });
static POOL_CHANGED: Condvar = Condvar::new();
static IDLE_WATCHER: OnceLock<()> = OnceLock::new();

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Un processus libre, ou un nouveau si la limite n'est pas atteinte ; sinon attend qu'un processus soit rendu.
fn acquire(found: &Launcher) -> Result<Process, String> {
    let mut pool = lock(&POOL);
    loop {
        if let Some(mut process) = pool.idle.pop() {
            // Un processus mort au repos (tué de l'extérieur, plantage) est écarté : il ferait échouer l'écriture à venir.
            if matches!(process.child.try_wait(), Ok(None)) { return Ok(process); }
            pool.running -= 1;
            continue;
        }
        if pool.running < MAX_PROCESSES {
            pool.running += 1;
            let generation = pool.generation;
            drop(pool);
            IDLE_WATCHER.get_or_init(|| { std::thread::spawn(watch_idle); });
            return Process::start(found, generation).inspect_err(|_| {
                lock(&POOL).running -= 1;
                POOL_CHANGED.notify_one();
            });
        }
        pool = POOL_CHANGED.wait(pool).unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// Rend un processus au pool ; il est arrêté s'il a échoué ou si les réglages ont changé depuis son démarrage.
fn release(process: Process, healthy: bool) {
    let mut pool = lock(&POOL);
    pool.last_used = Some(Instant::now());
    if healthy && process.generation == pool.generation {
        pool.idle.push(process);
        drop(pool);
    } else {
        pool.running -= 1;
        drop(pool);
        process.stop();
    }
    POOL_CHANGED.notify_one();
}

/// Arrête les processus au repos depuis `IDLE_TIMEOUT` (fil unique, vivant tant que l'application tourne).
fn watch_idle() {
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let stale: Vec<Process> = {
            let mut pool = lock(&POOL);
            if pool.idle.is_empty() || pool.last_used.is_some_and(|last| last.elapsed() < IDLE_TIMEOUT) { continue; }
            let stale: Vec<Process> = std::mem::take(&mut pool.idle);
            pool.running -= stale.len();
            stale
        };
        for process in stale { process.stop(); }
    }
}

/// Stops idle processes; active processes are stopped when returned. Called on app exit and setting changes.
/// Does not set CLOSING because `set_metadata_writer` also calls `shutdown()`.
pub fn shutdown() {
    let idle: Vec<Process> = {
        let mut pool = lock(&POOL);
        pool.generation += 1;
        let idle: Vec<Process> = std::mem::take(&mut pool.idle);
        pool.running -= idle.len();
        idle
    };
    for process in idle { process.stop(); }
}

/// Tracks in-flight `write_to` calls and coordinates graceful shutdown draining.
struct WriteTracker {
    active: Mutex<usize>,
    changed: Condvar,
    closing: AtomicBool,
}

impl WriteTracker {
    const fn new() -> Self {
        Self {
            active: Mutex::new(0),
            changed: Condvar::new(),
            closing: AtomicBool::new(false),
        }
    }

    fn enter(&self) -> std::io::Result<WriteTrackerGuard<'_>> {
        let mut active = lock(&self.active);
        if self.closing.load(Ordering::SeqCst) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Fermeture de l'application en cours : écriture annulée",
            ));
        }
        *active += 1;
        Ok(WriteTrackerGuard { tracker: self })
    }

    fn has_active_writes(&self) -> bool {
        *lock(&self.active) > 0
    }

    /// Atomically marks the tracker as closing under the active-write mutex and returns whether any write is in flight.
    fn try_begin_shutdown(&self) -> bool {
        let active = lock(&self.active);
        self.closing.store(true, Ordering::SeqCst);
        *active > 0
    }

    #[cfg(test)]
    fn wait_for_active_writes(&self, timeout: Duration) -> bool {
        let active = lock(&self.active);
        let (guard, _) = self
            .changed
            .wait_timeout_while(active, timeout, |count| *count > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard == 0
    }

    fn begin_shutdown_and_wait(&self, timeout: Duration) -> bool {
        let active = lock(&self.active);
        self.closing.store(true, Ordering::SeqCst);
        let (guard, _) = self
            .changed
            .wait_timeout_while(active, timeout, |count| *count > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard == 0
    }
}

struct WriteTrackerGuard<'a> {
    tracker: &'a WriteTracker,
}

impl Drop for WriteTrackerGuard<'_> {
    fn drop(&mut self) {
        let mut active = lock(&self.tracker.active);
        *active = active.saturating_sub(1);
        self.tracker.changed.notify_all();
    }
}

static WRITE_TRACKER: WriteTracker = WriteTracker::new();

/// RAII guard tracking an active `write_to` call (`ExifTool` execution, recovery, flush, rename).
struct ActiveWriteGuard(#[allow(dead_code)] WriteTrackerGuard<'static>);

impl ActiveWriteGuard {
    fn enter() -> std::io::Result<Self> {
        WRITE_TRACKER.enter().map(Self)
    }
}

/// Returns true if any `write_to` call is currently in progress.
pub fn has_active_writes() -> bool {
    WRITE_TRACKER.has_active_writes()
}

/// Atomically marks the application as shutting down under the active-write mutex so no new `write_to` call can
/// start between `ExitRequested` and `Exit`, and returns true if any write is currently in flight.
pub fn try_begin_shutdown() -> bool {
    WRITE_TRACKER.try_begin_shutdown()
}

/// Waits up to `timeout` for active writes to reach zero. Returns true if all active writes finished.
#[cfg(test)]
fn wait_for_active_writes(timeout: Duration) -> bool {
    WRITE_TRACKER.wait_for_active_writes(timeout)
}

/// Rejects any new `write_to` calls, waits up to `timeout` for in-flight writes to finish, and stops idle processes.
/// Returns true if all active writes finished before `timeout`.
pub fn begin_shutdown_and_wait(timeout: Duration) -> bool {
    let finished = WRITE_TRACKER.begin_shutdown_and_wait(timeout);
    shutdown();
    finished
}

/// Executes an `ExifTool` command on the persistent pool, rejecting raw newlines, checking for `Error` lines on stderr,
/// and logging any `Warning` lines. Returns `(stdout, stderr)`.
fn run_raw(args: &[String]) -> std::io::Result<(String, String)> {
    if args.iter().any(|arg| arg.contains(['\n', '\r'])) {
        return Err(std::io::Error::other("Valeur de métadonnée invalide (retour à la ligne)"));
    }
    let found = launcher().map_err(|error| std::io::Error::other(format!("{error} : écriture refusée (voir Paramètres, onglet Métadonnées)")))?;
    let mut process = acquire(&found).map_err(std::io::Error::other)?;
    let result = process.execute(args);
    release(process, result.is_ok());
    let (stdout, stderr) = result.map_err(std::io::Error::other)?;
    let errors: Vec<&str> = stderr.lines().filter(|line| line.starts_with("Error")).map(|line| line.trim_start_matches("Error:").trim()).collect();
    if !errors.is_empty() { return Err(std::io::Error::other(format!("ExifTool : {}", errors.join(" ; ")))); }
    // Avertissements (champ ignoré, format inattendu…) : l'écriture reste un succès, mais la trace aide à comprendre un champ manquant.
    for warning in stderr.lines().filter(|line| line.starts_with("Warning")) {
        eprintln!("ExifTool warning: {} ({})", warning.trim(), args.last().map(String::as_str).unwrap_or_default());
    }
    Ok((stdout, stderr))
}

/// Exécute une commande d'écriture : succès seulement si `ExifTool` annonce le fichier écrit (ou déjà à jour) sans erreur.
fn run(args: Vec<String>) -> std::io::Result<()> {
    let (stdout, stderr) = run_raw(&args)?;
    let done = stdout.lines().any(|line| {
        let line = line.trim();
        line.starts_with("1 ") && (line.ends_with("files updated") || line.ends_with("files unchanged") || line.ends_with("files created"))
    });
    if done { return Ok(()); }
    let detail = format!("{} {}", stdout.trim(), stderr.trim());
    Err(std::io::Error::other(format!("ExifTool n'a pas écrit le fichier : {}", detail.trim())))
}

// ---------------------------------------------------------------------------
// Écritures (mêmes cibles que l'écriture interne d'exif.rs, plus l'EXIF des JPEG)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Target {
    /// JPEG : XMP, IPTC et EXIF du fichier.
    Jpeg,
    /// HEIC / HEIF : XMP du fichier.
    Heif,
    /// Autres formats (RAW, PNG, vidéos…) : sidecar XMP.
    Sidecar,
}

fn target_of(path: &Path) -> Target {
    if sidecar_only() {
        return Target::Sidecar;
    }
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => Target::Jpeg,
        "heic" | "heif" | "hif" => Target::Heif,
        _ => Target::Sidecar,
    }
}

/// Affectation `-TAG=valeur`, valeur échappée pour l'option -ec d'`ExifTool` (barre oblique inverse doublée, retour à la ligne en `\n`, retour chariot en `\r`).
/// Valeur vide : la balise est supprimée.
fn assign(tag: &str, value: &str) -> String {
    format!("-{tag}={}", value.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r"))
}

/// Balise de liste : ses valeurs remplacent les anciennes ; liste vide = balise supprimée.
fn push_list(args: &mut Vec<String>, tag: &str, values: impl IntoIterator<Item = String>) {
    let before = args.len();
    for value in values { args.push(assign(tag, &value)); }
    if args.len() == before { args.push(assign(tag, "")); }
}

/// Refuses immediately if `file` is a symlink or read-only so `ExifTool` cannot follow/replace a symlink
/// or replace a read-only file via rename (POSIX) / fail mid-write (Windows).
fn ensure_writable(file: &Path) -> std::io::Result<()> {
    let link_meta = std::fs::symlink_metadata(file)?;
    if link_meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Écriture refusée sur un lien symbolique : {}", file.display()),
        ));
    }
    if link_meta.permissions().readonly() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Fichier en lecture seule : {}", file.display()),
        ));
    }
    Ok(())
}

/// Clears the read-only attribute on a disposable temporary file (e.g., copied from a read-only shared `seed` sidecar).
fn make_writable(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::metadata(path)?;
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        std::fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// Best-effort removal of a disposable temporary file, clearing Windows read-only attribute if needed.
fn remove_temp_file(path: &Path) {
    #[cfg(windows)]
    if let Ok(metadata) = std::fs::metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
    }
    let _ = std::fs::remove_file(path);
}

/// Prevents `ExifTool` from interpreting a relative path starting with `-` as an option,
/// and rejects non-UTF8 paths rather than sending lossy `U+FFFD` replacement characters to `ExifTool`.
/// `--` cannot be used in `-stay_open True -@ -` mode because `ExifTool` would treat `-execute` and `-stay_open` as filenames.
fn safe_arg_path(path: &Path) -> std::io::Result<String> {
    let raw = path.to_str().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("Chemin non-UTF8 non pris en charge par ExifTool : {}", path.display()),
        )
    })?;
    if raw.starts_with('-') {
        Ok(format!(".{}{raw}", std::path::MAIN_SEPARATOR))
    } else {
        Ok(raw.to_string())
    }
}

/// Executes `-overwrite_original` on `file` with a dash-safe path.
/// When `track_recovery` is true, invokes `recover_after_failure` and records any `Recovery`; when false (disposable temp), cleans up silently.
fn overwrite_file(file: &Path, tag_args: Vec<String>, track_recovery: bool) -> std::io::Result<()> {
    let mut args = vec!["-overwrite_original".to_string()];
    args.extend(tag_args);
    args.push(safe_arg_path(file)?);
    run(args).map_err(|error| {
        if track_recovery {
            match recover_after_failure(file) {
                None => error,
                Some(mut recovery) => {
                    let message = format!("{error} ; {}", recovery.note());
                    recovery.error = error.to_string();
                    lock(&RECOVERIES).push(recovery);
                    std::io::Error::other(message)
                }
            }
        } else {
            remove_temp_file(&exiftool_temp_of(file));
            remove_temp_file(file);
            error
        }
    })
}

/// Modifies an existing file: checks writability, runs `ExifTool` (`<file>_exiftool_tmp` then replace), tracks recovery on failure, and flushes to disk.
fn overwrite(file: &Path, tag_args: Vec<String>) -> std::io::Result<()> {
    ensure_writable(file)?;
    overwrite_file(file, tag_args, true)?;
    crate::flush_to_disk(file)?;
    Ok(())
}

/// What `recover_after_failure` had to do beyond removing a leftover: these cases must reach the user (blocking dialog and log file),
/// not only the error text of one file among others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryKind {
    /// `ExifTool` had erased the original: its temporary file was renamed back to the original name.
    Restored,
    /// `ExifTool` had erased the original and the temporary file could not be renamed back: it is the only copy of the photo.
    OnlyCopyKept,
    /// The state of the original is unclear: the temporary file is kept, just in case.
    TempKept,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Recovery {
    pub kind: RecoveryKind,
    pub file: String,
    pub temp: String,
    /// Why the temporary file was kept (rename or read error, original no longer a file); empty when restored.
    pub detail: String,
    /// `ExifTool` error that caused the cleanup (filled by `overwrite`).
    pub error: String,
}

impl Recovery {
    /// Text appended to the error of the file (failure lists, toasts).
    fn note(&self) -> String {
        match self.kind {
            RecoveryKind::Restored => "le fichier, effacé par ExifTool, a été restauré depuis sa copie temporaire (métadonnées à vérifier)".to_string(),
            RecoveryKind::OnlyCopyKept => format!(
                "ExifTool a effacé le fichier d'origine : sa seule copie est « {} » (non supprimée, à renommer à la main : {})", self.temp, self.detail
            ),
            RecoveryKind::TempKept => format!("copie temporaire « {} » conservée par précaution ({})", self.temp, self.detail),
        }
    }
}

/// Recoveries not yet reported to the user, taken by `take_recoveries` once a write operation is over.
static RECOVERIES: Mutex<Vec<Recovery>> = Mutex::new(Vec::new());

pub fn take_recoveries() -> Vec<Recovery> {
    std::mem::take(&mut *lock(&RECOVERIES))
}

/// Writes one log file for `recoveries` in `logs_dir` (created if needed), named after `now`: `write-recovery_<date>_<time>.log`
/// (`-2`, `-3`… added if the name is taken, an existing log is never overwritten). Returns its path.
pub fn write_recovery_log(logs_dir: &Path, recoveries: &[Recovery], now: chrono::DateTime<chrono::Local>) -> std::io::Result<PathBuf> {
    let mut text = format!(
        "photoboggan {} - metadata write recovery - {}\n{} file(s) needed attention after a failed ExifTool write.\n",
        env!("CARGO_PKG_VERSION"), now.format("%Y-%m-%d %H:%M:%S %:z"), recoveries.len()
    );
    for recovery in recoveries {
        let status = match recovery.kind {
            RecoveryKind::Restored => "RESTORED: the original had been erased by ExifTool and was restored from its temporary copy (check its metadata)",
            RecoveryKind::OnlyCopyKept => "ONLY COPY KEPT: the original was erased by ExifTool; the temporary file below is the only copy of the photo, rename it by hand",
            RecoveryKind::TempKept => "TEMPORARY FILE KEPT: the state of the original is unclear; the temporary file below was kept as a precaution",
        };
        text.push_str(&format!("\n{status}\n  File: {}\n", recovery.file));
        if recovery.kind != RecoveryKind::Restored { text.push_str(&format!("  Temporary file: {}\n", recovery.temp)); }
        if !recovery.detail.is_empty() { text.push_str(&format!("  Reason: {}\n", recovery.detail)); }
        if !recovery.error.is_empty() { text.push_str(&format!("  ExifTool error: {}\n", recovery.error)); }
    }
    crate::write_timestamped_log(logs_dir, "write-recovery", &text, now)
}

/// Temporary file `ExifTool` writes next to `file` with `-overwrite_original`.
fn exiftool_temp_of(file: &Path) -> PathBuf {
    crate::exif::append_os_suffix(file, "_exiftool_tmp")
}

/// Cleanup after a failed `ExifTool` write on `file`. Returns what was done when something beyond a plain failure happened.
///
/// When its first rename fails, `ExifTool` deletes the original and renames again; if that second rename fails too, the temporary file is the
/// only copy left (seen on volumes without POSIX delete semantics: FAT32 / exFAT, network shares, with the file held open by another program).
/// So the temporary file is deleted only when the original is known to still exist:
/// - original present: the temporary file is a leftover, it is deleted (nothing left in the user's folder);
/// - original missing: the temporary file (complete, written by `ExifTool` before the rename) is renamed back to the original name;
/// - anything else (state unknown, rename impossible): the temporary file is kept and its path is reported. Never deleted in doubt.
fn recover_after_failure(file: &Path) -> Option<Recovery> {
    let temp = exiftool_temp_of(file);
    if std::fs::symlink_metadata(&temp).is_err() { return None; }
    let recovery = |kind: RecoveryKind, detail: String| Some(Recovery {
        kind,
        file: file.display().to_string(),
        temp: temp.display().to_string(),
        detail,
        error: String::new(),
    });
    match std::fs::symlink_metadata(file) {
        Ok(metadata) if !metadata.is_file() => recovery(RecoveryKind::TempKept, format!("« {} » n'est plus un fichier", file.display())),
        Ok(_) => {
            // Windows: ExifTool copies the original's read-only attribute, and a read-only file cannot be deleted as is.
            #[cfg(windows)]
            if let Ok(metadata) = std::fs::metadata(&temp) {
                let mut permissions = metadata.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&temp, permissions);
            }
            let _ = std::fs::remove_file(&temp);
            None
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match std::fs::rename(&temp, file) {
            Ok(()) => {
                eprintln!("ExifTool erased {} before failing: restored from its temporary file", file.display());
                recovery(RecoveryKind::Restored, String::new())
            }
            Err(rename_error) => recovery(RecoveryKind::OnlyCopyKept, rename_error.to_string()),
        },
        Err(error) => recovery(RecoveryKind::TempKept, format!("fichier d'origine illisible : {error}")),
    }
}

#[cfg(windows)]
fn normalized_lock_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    };
    stripped.replace('\\', "/").to_ascii_lowercase()
}

/// Per-stem striped mutexes: two files sharing `(parent_dir, file_stem)` (such as `IMG_001.ARW` and `IMG_001.JPG`
/// sharing `IMG_001.xmp`) serialize on the same lock, while unrelated photos stay parallel.
pub(crate) fn path_lock(path: &Path) -> std::sync::MutexGuard<'static, ()> {
    #[allow(clippy::declare_interior_mutable_const)]
    const UNLOCKED: Mutex<()> = Mutex::new(());
    static LOCKS: [Mutex<()>; 16] = [UNLOCKED; 16];
    let mut hasher = DefaultHasher::new();
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    #[cfg(windows)]
    {
        normalized_lock_key(parent).hash(&mut hasher);
        stem.hash(&mut hasher);
    }
    #[cfg(not(windows))]
    {
        parent.hash(&mut hasher);
        stem.hash(&mut hasher);
    }
    lock(&LOCKS[(hasher.finish() % LOCKS.len() as u64) as usize])
}

/// Monotonic write counter used by `library_sync::store_read_batch` to skip overwriting rows updated by a newer write.
static WRITE_EPOCH: AtomicU64 = AtomicU64::new(0);
static RECENT_WRITES: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
const MAX_RECENT_WRITES: usize = 4096;

fn recent_writes() -> &'static Mutex<HashMap<String, u64>> {
    RECENT_WRITES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn write_path_key(path: &Path) -> String {
    #[cfg(windows)]
    { normalized_lock_key(path) }
    #[cfg(not(windows))]
    { path.to_string_lossy().into_owned() }
}

/// Returns the current metadata-write epoch (lock-free).
pub(crate) fn write_epoch() -> u64 {
    WRITE_EPOCH.load(Ordering::Acquire)
}

/// Records that a metadata write started on `path`, advancing `WRITE_EPOCH`.
/// Bounded to `MAX_RECENT_WRITES` entries to keep memory constant over long sessions.
pub(crate) fn record_path_write(path: &Path) {
    let key = write_path_key(path);
    let mut map = lock(recent_writes());
    let epoch = WRITE_EPOCH.load(Ordering::Relaxed) + 1;
    if map.len() >= MAX_RECENT_WRITES && !map.contains_key(&key) {
        let cutoff = epoch.saturating_sub((MAX_RECENT_WRITES / 2) as u64);
        map.retain(|_, &mut recorded| recorded >= cutoff);
        if map.len() >= MAX_RECENT_WRITES {
            map.clear();
        }
    }
    map.insert(key, epoch);
    WRITE_EPOCH.store(epoch, Ordering::Release);
}

/// Returns true if a metadata write touched `path` after `since_epoch`.
/// Lock-free fast path when no write occurred since `since_epoch`.
pub(crate) fn was_written_since(path: &Path, since_epoch: u64) -> bool {
    if WRITE_EPOCH.load(Ordering::Acquire) == since_epoch {
        return false;
    }
    let key = write_path_key(path);
    let map = lock(recent_writes());
    map.get(&key).is_some_and(|&epoch| epoch > since_epoch)
}

/// Unique temporary sidecar path preserving the `.xmp` extension so `ExifTool` infers XMP format.
fn temp_sidecar_path(image_path: &Path) -> PathBuf {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(1);
    let n = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    crate::exif::append_os_suffix(image_path, &format!(".photoboggan-{}-{n}.tmp.xmp", std::process::id()))
}

/// Publishes `temp` to a new `sidecar` without overwriting one that appeared meanwhile.
/// Uses `hard_link` + unlink on filesystems that support it; falls back to checking absence
/// via `symlink_metadata` + `rename` on filesystems without hard links (FAT32/exFAT/SMB).
fn publish_new_sidecar(temp: &Path, sidecar: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(temp, sidecar) {
        Ok(()) => {
            remove_temp_file(temp);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => match std::fs::symlink_metadata(sidecar) {
            Ok(_) => Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("Le sidecar « {} » existe déjà", sidecar.display()),
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::fs::rename(temp, sidecar),
            Err(error) => Err(error),
        },
    }
}

fn is_embedded_metadata_format(path: &Path) -> bool {
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or_default().to_ascii_lowercase();
    matches!(extension.as_str(), "jpg" | "jpeg" | "heic" | "heif" | "hif")
}

#[derive(Clone, Copy, Default)]
struct TouchedFields {
    keywords: bool,
    title: bool,
    description: bool,
    author: bool,
    copyright: bool,
    credit: bool,
    usage_terms: bool,
    author_email: bool,
    rating: bool,
    label: bool,
    pick: bool,
    orientation: bool,
}

impl TouchedFields {
    fn from_update(update: &crate::exif::MetadataUpdate) -> Self {
        Self {
            keywords: update.keywords.is_some(),
            title: update.title.is_some(),
            description: update.description.is_some(),
            author: update.author.is_some(),
            copyright: update.copyright.is_some(),
            credit: update.credit.is_some(),
            usage_terms: update.usage_terms.is_some(),
            author_email: update.author_email.is_some(),
            ..Default::default()
        }
    }

    fn from_edit(edit: crate::exif::XmpEdit) -> Self {
        Self {
            rating: edit.rating.is_some(),
            label: edit.label.is_some(),
            pick: edit.pick.is_some(),
            ..Default::default()
        }
    }

    fn orientation() -> Self {
        Self { orientation: true, ..Default::default() }
    }
}

fn existing_has_editable_metadata(meta: &crate::exif::ExifMetadata) -> bool {
    meta.rating > 0
        || meta.color_flag != "none"
        || meta.pick_flag != "none"
        || !meta.keywords.is_empty()
        || !meta.keyword_paths.is_empty()
        || !meta.title.is_empty()
        || !meta.caption.is_empty()
        || !meta.rights.author.is_empty()
        || !meta.rights.copyright.is_empty()
        || !meta.rights.credit.is_empty()
        || !meta.rights.usage_terms.is_empty()
        || !meta.rights.author_email.is_empty()
        || meta.faces.regions.as_ref().is_some_and(|regions| !regions.is_empty())
        || meta.gps_sources[1].is_some()
        || meta.rating_sources[..3].iter().any(|rating| rating.is_some_and(|value| value != 0))
        || meta.pick_sources.iter().any(|pick| pick.is_some_and(|value| value != "none"))
}

fn seed_args_from_meta(meta: &crate::exif::ExifMetadata, touched: TouchedFields) -> Vec<String> {
    let mut args = Vec::new();
    if !touched.keywords {
        if !meta.keyword_paths.is_empty() {
            let mut leaves = crate::exif::keyword_leaves(&meta.keyword_paths);
            for word in meta.keywords.split(", ").filter(|w| !w.is_empty()) {
                if !leaves.iter().any(|existing| existing.eq_ignore_ascii_case(word)) {
                    leaves.push(word.to_string());
                }
            }
            let joined = |separator: &str| meta.keyword_paths.iter().map(|segments| segments.join(separator)).collect::<Vec<_>>();
            push_list(&mut args, "XMP-dc:Subject", leaves);
            push_list(&mut args, "XMP-digiKam:TagsList", joined("/"));
            push_list(&mut args, "XMP-lr:HierarchicalSubject", joined("|"));
            push_list(&mut args, "XMP-mediapro:CatalogSets", joined("|"));
            push_list(&mut args, "XMP-microsoft:LastKeywordXMP", joined("/"));
            args.push(assign("XMP-acdsee:Categories", &crate::exif::acdsee_categories_value(&meta.keyword_paths)));
        } else if !meta.keywords.is_empty() {
            let flat: Vec<String> = meta.keywords.split(", ").filter(|w| !w.is_empty()).map(str::to_string).collect();
            push_list(&mut args, "XMP-dc:Subject", flat);
        }
    }
    if !touched.title && !meta.title.is_empty() {
        args.push(assign(&lang_alt_tag("XMP-dc:Title", &meta.title), &meta.title));
        args.push(assign("XMP-acdsee:Caption", &meta.title));
    }
    if !touched.description && !meta.caption.is_empty() {
        for tag in ["XMP-dc:Description", "XMP-exif:UserComment", "XMP-tiff:ImageDescription"] {
            args.push(assign(&lang_alt_tag(tag, &meta.caption), &meta.caption));
        }
        args.push(assign("XMP-acdsee:Notes", &meta.caption));
    }
    if !touched.author && !meta.rights.author.is_empty() {
        let authors = crate::exif::split_authors(&meta.rights.author);
        if !authors.is_empty() {
            let joined = authors.join("; ");
            push_list(&mut args, "XMP-dc:Creator", authors);
            args.push(assign("XMP-tiff:Artist", &joined));
        }
    }
    if !touched.copyright && !meta.rights.copyright.is_empty() {
        args.push(assign("XMP-dc:Rights", &meta.rights.copyright));
        args.push(assign(&lang_alt_tag("XMP-tiff:Copyright", &meta.rights.copyright), &meta.rights.copyright));
    }
    if !touched.credit && !meta.rights.credit.is_empty() {
        args.push(assign("XMP-photoshop:Credit", &meta.rights.credit));
    }
    if !touched.usage_terms && !meta.rights.usage_terms.is_empty() {
        args.push(assign("XMP-xmpRights:UsageTerms", &meta.rights.usage_terms));
    }
    if !touched.author_email && !meta.rights.author_email.is_empty() {
        args.push(assign("XMP-iptcCore:CreatorWorkEmail", &meta.rights.author_email));
    }
    if !touched.rating {
        let has_embedded_xmp_rating = meta.rating_sources[..3].iter().any(|rating| rating.is_some_and(|value| value != 0));
        if meta.rating > 0 || has_embedded_xmp_rating {
            let rating = meta.rating.clamp(0, 5);
            let microsoft_rating = match rating { 0 => 0, 1 => 1, 2 => 25, 3 => 50, 4 => 75, _ => 99 };
            args.push(assign("XMP-xmp:Rating", &rating.to_string()));
            args.push(assign("XMP-acdsee:Rating", &rating.to_string()));
            args.push(assign("XMP-microsoft:RatingPercent", &microsoft_rating.to_string()));
        }
    }
    if !touched.label && meta.color_flag != "none" {
        if let Ok(Some(label)) = crate::exif::label_for_color_flag(&meta.color_flag) {
            let number = crate::exif::color_to_urgency_and_digikam(label).map(|v| v.to_string()).unwrap_or_default();
            args.push(assign("XMP-xmp:Label", label));
            args.push(assign("XMP-photoshop:Urgency", &number));
            args.push(assign("XMP-digiKam:ColorLabel", &number));
        }
    }
    if !touched.pick {
        let has_embedded_xmp_pick = meta.pick_sources.iter().any(|pick| pick.is_some_and(|value| value != "none"));
        if meta.pick_flag != "none" || has_embedded_xmp_pick {
            let (digikam, xmpdm_pick, xmpdm_good) = crate::exif::pick_values(&meta.pick_flag);
            args.push(assign("XMP-digiKam:PickLabel", &digikam.to_string()));
            args.push(assign("XMP-xmpDM:Pick", &xmpdm_pick.to_string()));
            args.push(assign("XMP-xmpDM:Good", xmpdm_good.unwrap_or_default()));
        }
    }
    if !touched.orientation && meta.faces.orientation > 1 {
        args.push(format!("-XMP-tiff:Orientation#={}", meta.faces.orientation));
    }
    args
}

/// Moves an old sidecar to the OS trash after a naming migration when enabled and safe (never permanently deletes,
/// and never trashes a `photo.xmp` that still has another sibling in the folder).
fn maybe_trash_migrated_sidecar(image_path: &Path, old_sidecar: &Path) {
    if !trash_migrated_sidecar() {
        return;
    }
    let appended = crate::exif::append_os_suffix(image_path, ".xmp");
    let is_compatible = !old_sidecar.to_string_lossy().eq_ignore_ascii_case(&appended.to_string_lossy());
    if is_compatible && crate::exif::has_same_stem_sibling(image_path) != Some(false) {
        return;
    }
    if !crate::has_trash(&old_sidecar.to_string_lossy()) {
        return;
    }
    if let Err(error) = crate::trash_strict(old_sidecar) {
        eprintln!("Migrated sidecar not moved to trash ({}): {error}", old_sidecar.display());
    }
}

/// Writes `tag_args` to the file or its already-resolved XMP sidecar target under `ActiveWriteGuard` + `path_lock`.
/// `has_values`: false when only deleting, in which case a missing sidecar (without `seed`) is not created unless
/// `sidecar_only()` is active on an embedded-metadata image that already holds editable metadata (Option B).
fn write_to_resolved(
    image_path: &Path,
    target: Target,
    sidecar: Option<crate::exif::SidecarTarget>,
    tag_args: Vec<String>,
    has_values: bool,
    touched: TouchedFields,
) -> std::io::Result<()> {
    record_path_write(image_path);
    if !matches!(target, Target::Sidecar) { return overwrite(image_path, tag_args); }
    // See exif::write_xmp_sidecar_with: never a sidecar for an image that is no longer there.
    if !image_path.is_file() { return Err(crate::exif::image_gone(image_path)); }
    let crate::exif::SidecarTarget { path: sidecar, exists, seed, migrated_from } = sidecar.unwrap_or_else(|| crate::exif::sidecar_target(image_path));
    if exists { return overwrite(&sidecar, tag_args); }
    let temp = temp_sidecar_path(image_path);
    remove_temp_file(&temp);
    if let Some(seed) = seed {
        let created = std::fs::copy(&seed, &temp)
            .and_then(|_| make_writable(&temp))
            .and_then(|()| overwrite_file(&temp, tag_args, false))
            .and_then(|()| crate::flush_to_disk(&temp))
            .and_then(|()| publish_new_sidecar(&temp, &sidecar));
        if created.is_err() {
            remove_temp_file(&exiftool_temp_of(&temp));
            remove_temp_file(&temp);
        } else {
            crate::sync_parent_dir(&sidecar);
            if let Some(old_path) = migrated_from {
                maybe_trash_migrated_sidecar(image_path, &old_path);
            }
        }
        return created;
    }
    if sidecar_only() && is_embedded_metadata_format(image_path) {
        let existing = crate::exif::read_exif_without_sidecar(image_path);
        if !has_values && !existing_has_editable_metadata(&existing) {
            return Ok(());
        }
        let mut seed_args = Vec::new();
        if crate::exif::read_embedded_xmp(image_path).is_some() {
            seed_args.push("-tagsFromFile".to_string());
            seed_args.push(safe_arg_path(image_path)?);
            seed_args.push("-XMP:All".to_string());
        }
        seed_args.extend(seed_args_from_meta(&existing, touched));
        seed_args.extend(tag_args);
        let created = std::fs::write(&temp, crate::exif::EMPTY_XMP_PACKET.as_bytes())
            .and_then(|()| overwrite_file(&temp, seed_args, false))
            .and_then(|()| crate::flush_to_disk(&temp))
            .and_then(|()| publish_new_sidecar(&temp, &sidecar));
        if created.is_err() {
            remove_temp_file(&exiftool_temp_of(&temp));
            remove_temp_file(&temp);
        } else {
            crate::sync_parent_dir(&sidecar);
        }
        return created;
    }
    if !has_values { return Ok(()); }
    // New sidecar: created under a temporary name (.xmp extension kept so ExifTool infers format), flushed, then published without overwriting.
    let mut args = vec!["-o".to_string(), safe_arg_path(&temp)?];
    args.extend(tag_args);
    if let Err(error) = run(args) {
        remove_temp_file(&temp);
        return Err(error);
    }
    if let Err(error) = crate::flush_to_disk(&temp).and_then(|()| publish_new_sidecar(&temp, &sidecar)) {
        remove_temp_file(&temp);
        return Err(error);
    }
    crate::sync_parent_dir(&sidecar);
    Ok(())
}

/// Writes `tag_args` to the file or its XMP sidecar while the caller already holds `path_lock(image_path)`.
fn write_to_locked(
    image_path: &Path,
    _guard: &std::sync::MutexGuard<'static, ()>,
    tag_args: Vec<String>,
    has_values: bool,
    touched: TouchedFields,
) -> std::io::Result<()> {
    let _active_write = ActiveWriteGuard::enter()?;
    write_to_resolved(image_path, target_of(image_path), None, tag_args, has_values, touched)
}

/// Writes `tag_args` to the file or its XMP sidecar depending on format. `has_values`: false when only deleting,
/// in which case a missing sidecar is not created.
#[cfg(test)]
fn write_to(image_path: &Path, tag_args: Vec<String>, has_values: bool) -> std::io::Result<()> {
    let guard = path_lock(image_path);
    write_to_locked(image_path, &guard, tag_args, has_values, TouchedFields::default())
}

/// Preserved non-face MWG regions read from the target's existing `XMP-mwg-rs:RegionInfo`.
#[derive(Clone, Debug, Default, PartialEq)]
struct PreservedMwgRegions {
    regions: Vec<serde_json::Value>,
    applied_to_dimensions: Option<serde_json::Value>,
}

/// Returns true if a JSON MWG region object has a present, non-empty `Type` different from `Face` (case-insensitive).
fn is_non_face_region_json(item: &serde_json::Value) -> bool {
    item.as_object()
        .and_then(|map| map.get("Type"))
        .and_then(|value| value.as_str())
        .is_some_and(|region_type| {
            let trimmed = region_type.trim();
            !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("face")
        })
}

/// Parses `ExifTool` `-j -struct -n -XMP-mwg-rs:RegionInfo` output and keeps only non-face MWG regions.
/// When `require_present` is false (speculative probe for `ExtendedXMP` or non-UTF-8 sidecars), missing `RegionInfo`
/// is treated as having no non-face regions rather than failing the write.
fn parse_preserved_mwg_regions_with(json: &str, require_present: bool) -> std::io::Result<PreservedMwgRegions> {
    let root: serde_json::Value = serde_json::from_str(json)
        .map_err(|error| std::io::Error::other(format!("Impossible de lire les régions MWG existantes (JSON invalide) : {error}")))?;
    let entry = root
        .as_array()
        .and_then(|items| items.first())
        .and_then(|entry| entry.as_object())
        .ok_or_else(|| std::io::Error::other("Impossible de lire les régions MWG existantes : réponse JSON invalide"))?;
    let Some(region_info) = entry.get("RegionInfo").and_then(|info| info.as_object()) else {
        if !require_present {
            return Ok(PreservedMwgRegions::default());
        }
        return Err(std::io::Error::other("Impossible de lire les régions MWG existantes : structure RegionInfo absente"));
    };
    let applied_to_dimensions = region_info.get("AppliedToDimensions").filter(|value| value.is_object()).cloned();
    let regions = match region_info.get("RegionList") {
        Some(serde_json::Value::Array(items)) => items.iter().filter(|item| is_non_face_region_json(item)).cloned().collect(),
        Some(single @ serde_json::Value::Object(_)) => {
            if is_non_face_region_json(single) { vec![single.clone()] } else { Vec::new() }
        }
        _ if !require_present => Vec::new(),
        _ => return Err(std::io::Error::other("Impossible de lire les régions MWG existantes : RegionList absent ou invalide")),
    };
    Ok(PreservedMwgRegions { regions, applied_to_dimensions })
}

#[cfg(test)]
fn parse_preserved_mwg_regions(json: &str) -> std::io::Result<PreservedMwgRegions> {
    parse_preserved_mwg_regions_with(json, true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MwgProbe {
    Skip,
    KnownPresent,
    Speculative,
}

/// Decides whether `write_metadata` needs to invoke `ExifTool` to read non-face MWG regions before writing face regions.
/// Keeps the fast path (no extra `ExifTool` call) for standard JPEGs/HEICs/UTF-8 sidecars without non-face regions.
fn mwg_preservation_probe(target: Target, source: Option<&Path>, raw_xmp: Option<&str>) -> MwgProbe {
    if raw_xmp.is_some_and(crate::faces::has_non_face_mwg_regions) {
        return MwgProbe::KnownPresent;
    }
    if raw_xmp.is_some_and(|xml| xml.contains("HasExtendedXMP")) {
        return MwgProbe::Speculative;
    }
    if matches!(target, Target::Sidecar) && source.is_some() && raw_xmp.is_none() {
        return MwgProbe::Speculative;
    }
    MwgProbe::Skip
}

/// Reads `XMP-mwg-rs:RegionInfo` from `source` via the persistent `ExifTool` pool using `-j -struct -n`.
fn read_preserved_mwg_regions(source: &Path, require_present: bool) -> std::io::Result<PreservedMwgRegions> {
    let args = vec![
        "-j".to_string(),
        "-struct".to_string(),
        "-n".to_string(),
        "-XMP-mwg-rs:RegionInfo".to_string(),
        safe_arg_path(source)?,
    ];
    let (stdout, _) = run_raw(&args)?;
    parse_preserved_mwg_regions_with(&stdout, require_present)
}

/// Écrit les modifications `update` en une seule commande `ExifTool` :
/// - mots-clés actifs (un chemin par mot-clé) : dc:subject, digiKam `TagsList`, Lightroom hierarchicalSubject, Media Pro `CatalogSets`,
///   Microsoft `LastKeywordXMP`, `ACDSee` categories ; dans les JPEG, aussi IPTC Keywords et EXIF `XPKeywords` ;
/// - titre : XMP dc:title et acdsee:caption ; dans les JPEG, aussi IPTC `ObjectName` et EXIF `XPTitle` ;
/// - description : XMP dc:description, exif:UserComment, tiff:ImageDescription, acdsee:notes ; dans les JPEG, aussi le commentaire JPEG,
///   EXIF `ImageDescription`, `UserComment` et `XPComment`, et IPTC Caption ;
/// - auteur : XMP dc:creator et tiff:Artist ; dans les JPEG, aussi IPTC By-line et EXIF Artist ;
/// - copyright : XMP dc:rights et tiff:Copyright ; dans les JPEG, aussi IPTC `CopyrightNotice` et EXIF Copyright (« © » devient « (c) ») ;
/// - crédit : XMP photoshop:Credit ; dans les JPEG, aussi IPTC Credit ; conditions d'utilisation : XMP xmpRights:UsageTerms ;
///   e-mail de l'auteur : XMP Iptc4xmpCore:CreatorContactInfo / `CiEmailWork` ;
/// - zones de visage : MWG `RegionInfo` et Microsoft `RegionInfoMP` (mêmes champs que `exif::update_xmp_regions` ; `ACDSee` non écrit).
///   When writing face regions, existing non-face MWG regions (`Pet`, `Focus`, `BarCode`, etc.) are preserved.
///
/// Prepends `-tagsFromFile @ -IPTC:All` (excluding `CodedCharacterSet` and any IPTC tag overwritten by `update`)
/// so legacy non-UTF-8 IPTC tags in a JPEG are decoded and re-encoded as UTF-8 when `-IPTC:CodedCharacterSet=UTF8` is applied.
fn iptc_utf8_recode_prefix(update: &crate::exif::MetadataUpdate) -> Vec<String> {
    let mut prefix = vec![
        "-tagsFromFile".to_string(),
        "@".to_string(),
        "-IPTC:All".to_string(),
        "--IPTC:CodedCharacterSet".to_string(),
    ];
    if update.keywords.is_some() { prefix.push("--IPTC:Keywords".to_string()); }
    if update.clean_title().is_some() { prefix.push("--IPTC:ObjectName".to_string()); }
    if update.clean_description().is_some() { prefix.push("--IPTC:Caption-Abstract".to_string()); }
    if update.author_list().is_some() { prefix.push("--IPTC:By-line".to_string()); }
    if update.clean_copyright().is_some() { prefix.push("--IPTC:CopyrightNotice".to_string()); }
    if update.clean_credit().is_some() { prefix.push("--IPTC:Credit".to_string()); }
    prefix
}

#[cfg(test)]
pub fn write_metadata(image_path: &Path, update: &crate::exif::MetadataUpdate) -> std::io::Result<()> {
    let guard = path_lock(image_path);
    write_metadata_locked(image_path, &guard, update)
}

/// Writes `update` to `image_path` (or its sidecar) while the caller already holds `path_lock(image_path)`.
pub(crate) fn write_metadata_locked(
    image_path: &Path,
    _guard: &std::sync::MutexGuard<'static, ()>,
    update: &crate::exif::MetadataUpdate,
) -> std::io::Result<()> {
    let mut args = metadata_args(image_path, update);
    if args.is_empty() && update.regions.is_none() {
        return Ok(());
    }

    let _active_write = ActiveWriteGuard::enter()?;
    let target = target_of(image_path);

    if matches!(target, Target::Jpeg)
        && args.iter().any(|arg| arg == "-IPTC:CodedCharacterSet=UTF8")
        && crate::exif::jpeg_has_legacy_non_utf8_iptc(image_path)
    {
        let mut recoded = iptc_utf8_recode_prefix(update);
        recoded.extend(args);
        args = recoded;
    }

    let touched = TouchedFields::from_update(update);
    let Some(regions) = &update.regions else {
        return write_to_resolved(image_path, target, None, args, update.adds_values(), touched);
    };

    let mut sidecar_target: Option<crate::exif::SidecarTarget> = None;
    let (source, raw_xmp): (Option<PathBuf>, Option<String>) = match target {
        Target::Jpeg => {
            ensure_writable(image_path)?;
            (Some(image_path.to_path_buf()), crate::exif::read_embedded_jpeg_xmp(image_path))
        }
        Target::Heif => {
            ensure_writable(image_path)?;
            (Some(image_path.to_path_buf()), crate::heif::read_xmp(image_path))
        }
        Target::Sidecar => {
            if !image_path.is_file() { return Err(crate::exif::image_gone(image_path)); }
            let sc = crate::exif::sidecar_target(image_path);
            if sc.exists { ensure_writable(&sc.path)?; }
            let src = if sc.exists {
                Some(sc.path.clone())
            } else if let Some(seed) = sc.seed.clone() {
                Some(seed)
            } else if sidecar_only() && is_embedded_metadata_format(image_path) {
                Some(image_path.to_path_buf())
            } else {
                None
            };
            let xml = if sc.exists || sc.seed.is_some() {
                src.as_deref().and_then(|path| std::fs::read_to_string(path).ok())
            } else if sidecar_only() && is_embedded_metadata_format(image_path) {
                crate::exif::read_embedded_xmp(image_path)
            } else {
                None
            };
            sidecar_target = Some(sc);
            (src, xml)
        }
    };
    let preserved = match mwg_preservation_probe(target, source.as_deref(), raw_xmp.as_deref()) {
        MwgProbe::Skip => None,
        MwgProbe::KnownPresent => {
            let source_path = source.as_deref().ok_or_else(|| std::io::Error::other("Source XMP introuvable pour préserver les régions"))?;
            Some(read_preserved_mwg_regions(source_path, true)?)
        }
        MwgProbe::Speculative => {
            let source_path = source.as_deref().ok_or_else(|| std::io::Error::other("Source XMP introuvable pour préserver les régions"))?;
            Some(read_preserved_mwg_regions(source_path, false)?)
        }
    };
    let has_preserved = preserved.as_ref().is_some_and(|item| !item.regions.is_empty());
    args.extend(region_args(regions, preserved.as_ref()));
    write_to_resolved(image_path, target, sidecar_target, args, update.adds_values() || has_preserved, touched)
}

/// Escapes a value inside an `ExifTool` structure (`{Field=value,...}`): syntax characters, `#` (comment start),
/// and leading/trailing whitespace (otherwise trimmed by `ExifTool`'s struct parser) are prefixed with `|`.
fn struct_value(value: &str) -> String {
    let trimmed_start = value.len() - value.trim_start_matches([' ', '\t', '\n', '\r']).len();
    let trimmed_end = value.trim_end_matches([' ', '\t', '\n', '\r']).len();
    let mut escaped = String::with_capacity(value.len());
    for (index, character) in value.char_indices() {
        let is_edge_space = matches!(character, ' ' | '\t' | '\n' | '\r') && (index < trimmed_start || index >= trimmed_end);
        if is_edge_space || matches!(character, '|' | ',' | '=' | '{' | '}' | '[' | ']' | '#') {
            escaped.push('|');
        }
        escaped.push(character);
    }
    escaped
}

/// Serializes a `serde_json::Value` into `ExifTool`'s `{Key=val,...}` / `[...]` struct syntax.
fn json_to_exiftool_struct(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => struct_value(s),
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(json_to_exiftool_struct).collect();
            format!("[{}]", parts.join(","))
        }
        serde_json::Value::Object(map) => {
            let parts: Vec<String> = map.iter().map(|(key, val)| format!("{key}={}", json_to_exiftool_struct(val))).collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// Zones de visage : la structure entière est remplacée (liste vide : supprimée, sauf si des régions MWG non-visage sont préservées).
/// MWG : centre de la zone ; Microsoft : coin haut-gauche, valeurs séparées par des virgules (échappées dans la structure).
fn region_args(update: &crate::exif::RegionsUpdate, preserved: Option<&PreservedMwgRegions>) -> Vec<String> {
    let number = |value: f64| format!("{:.6}", value.clamp(0.0, 1.0));
    let mut mwg_regions: Vec<String> = update.regions.iter().map(|region| {
        let name = region.name.as_deref().map(|name| format!(",Name={}", struct_value(name))).unwrap_or_default();
        format!(
            "{{Area={{X={},Y={},W={},H={},Unit=normalized}}{name},Type=Face}}",
            number(region.x + region.w / 2.0), number(region.y + region.h / 2.0), number(region.w), number(region.h)
        )
    }).collect();
    if let Some(preserved) = preserved {
        mwg_regions.extend(preserved.regions.iter().map(json_to_exiftool_struct));
    }

    let mwg_arg = if mwg_regions.is_empty() {
        assign("XMP-mwg-rs:RegionInfo", "")
    } else {
        let dimensions = if update.width > 0 && update.height > 0 {
            format!("AppliedToDimensions={{W={},H={},Unit=pixel}},", update.width, update.height)
        } else if let Some(dims) = preserved.and_then(|item| item.applied_to_dimensions.as_ref()) {
            format!("AppliedToDimensions={},", json_to_exiftool_struct(dims))
        } else {
            String::new()
        };
        assign("XMP-mwg-rs:RegionInfo#", &format!("{{{dimensions}RegionList=[{}]}}", mwg_regions.join(",")))
    };

    let microsoft_arg = if update.regions.is_empty() {
        assign("XMP-MP:RegionInfoMP", "")
    } else {
        let microsoft_regions: Vec<String> = update.regions.iter().map(|region| {
            let name = region.name.as_deref().map(|name| format!("PersonDisplayName={},", struct_value(name))).unwrap_or_default();
            format!("{{{name}Rectangle={}|, {}|, {}|, {}}}", number(region.x), number(region.y), number(region.w), number(region.h))
        }).collect();
        assign("XMP-MP:RegionInfoMP", &format!("{{Regions=[{}]}}", microsoft_regions.join(",")))
    };

    vec![mwg_arg, microsoft_arg]
}

/// Nom d'une propriété XMP « liste de langues » à écrire. Valeur non vide : seule l'entrée `x-default` est remplacée, les traductions
/// (digiKam…) sont conservées, alors qu'écrire sans langue les supprime. Valeur vide : propriété retirée avec toutes ses langues.
fn lang_alt_tag(tag: &str, value: &str) -> String {
    if value.is_empty() { tag.to_string() } else { format!("{tag}-x-default") }
}

/// Arguments `ExifTool` des mots-clés, du titre et de la description de `update`.
fn metadata_args(image_path: &Path, update: &crate::exif::MetadataUpdate) -> Vec<String> {
    let jpeg = matches!(target_of(image_path), Target::Jpeg);
    let mut args = Vec::new();
    // Written IPTC values: declare UTF-8 when any value is non-ASCII.
    let mut iptc_values: Vec<String> = Vec::new();
    // Track any IPTC tag write or deletion on JPEG so Photoshop:IPTCDigest is recalculated.
    let mut wrote_iptc = false;
    if let Some(paths) = &update.keywords {
        let leaves = crate::exif::keyword_leaves(paths);
        let joined = |separator: &str| paths.iter().map(|segments| segments.join(separator)).collect::<Vec<_>>();
        push_list(&mut args, "XMP-dc:Subject", leaves.clone());
        push_list(&mut args, "XMP-digiKam:TagsList", joined("/"));
        push_list(&mut args, "XMP-lr:HierarchicalSubject", joined("|"));
        push_list(&mut args, "XMP-mediapro:CatalogSets", joined("|"));
        push_list(&mut args, "XMP-microsoft:LastKeywordXMP", joined("/"));
        // Catégories ACDSee : une seule valeur texte (l'arbre XML), qu'ExifTool échappe lui-même dans le paquet.
        let categories = if paths.is_empty() { String::new() } else { crate::exif::acdsee_categories_value(paths) };
        args.push(assign("XMP-acdsee:Categories", &categories));
        if jpeg {
            // IPTC : 64 octets au plus par mot-clé (coupés comme l'écriture interne).
            let iptc: Vec<String> = leaves.iter().map(|word| crate::exif::truncate_utf8(word, 64).to_string()).collect();
            push_list(&mut args, "IPTC:Keywords", iptc.clone());
            iptc_values.extend(iptc);
            wrote_iptc = true;
            // XPKeywords : mots séparés par « ; », donc les noms qui en contiennent sont omis de ce seul champ.
            let xp: Vec<&str> = leaves.iter().map(String::as_str).filter(|word| !word.contains(';')).collect();
            args.push(assign("EXIF:XPKeywords", &xp.join(";")));
        }
    }
    if let Some(title) = update.clean_title() {
        args.push(assign(&lang_alt_tag("XMP-dc:Title", &title), &title));
        args.push(assign("XMP-acdsee:Caption", &title));
        if jpeg {
            let object_name = crate::exif::truncate_utf8(&title, 64).to_string();
            args.push(assign("IPTC:ObjectName", &object_name));
            iptc_values.push(object_name);
            wrote_iptc = true;
            args.push(assign("EXIF:XPTitle", &title));
        }
    }
    if let Some(description) = update.clean_description() {
        for tag in ["XMP-dc:Description", "XMP-exif:UserComment", "XMP-tiff:ImageDescription"] {
            args.push(assign(&lang_alt_tag(tag, &description), &description));
        }
        args.push(assign("XMP-acdsee:Notes", &description));
        if jpeg {
            for tag in ["File:Comment", "EXIF:ImageDescription", "EXIF:UserComment", "EXIF:XPComment"] {
                args.push(assign(tag, &description));
            }
            let caption = crate::exif::truncate_utf8(&description, 2000).to_string();
            args.push(assign("IPTC:Caption-Abstract", &caption));
            iptc_values.push(caption);
            wrote_iptc = true;
        }
    }
    // Auteur et droits (exif::update_xmp_rights pour le XMP). Les valeurs IPTC sont coupées à la longueur de la norme comme à l'écriture interne.
    if let Some(authors) = update.author_list() {
        let joined = authors.join("; ");
        push_list(&mut args, "XMP-dc:Creator", authors.clone());
        args.push(assign("XMP-tiff:Artist", &joined));
        if jpeg {
            let by_lines: Vec<String> = authors.iter().map(|name| crate::exif::truncate_utf8(name, 32).to_string()).collect();
            push_list(&mut args, "IPTC:By-line", by_lines.clone());
            iptc_values.extend(by_lines);
            wrote_iptc = true;
            args.push(assign("EXIF:Artist", &joined));
        }
    }
    if let Some(copyright) = update.clean_copyright() {
        // Sans suffixe de langue : seule l'entrée x-default est écrite, les autres langues de dc:rights sont effacées.
        args.push(assign("XMP-dc:Rights", &copyright));
        args.push(assign(&lang_alt_tag("XMP-tiff:Copyright", &copyright), &copyright));
        if jpeg {
            let notice = crate::exif::truncate_utf8(&copyright, 128).to_string();
            args.push(assign("IPTC:CopyrightNotice", &notice));
            iptc_values.push(notice);
            wrote_iptc = true;
            // L'EXIF Copyright est de l'ASCII : « © » devient « (c) ».
            args.push(assign("EXIF:Copyright", &copyright.replace('©', "(c)")));
        }
    }
    if let Some(credit) = update.clean_credit() {
        args.push(assign("XMP-photoshop:Credit", &credit));
        if jpeg {
            let iptc = crate::exif::truncate_utf8(&credit, 32).to_string();
            args.push(assign("IPTC:Credit", &iptc));
            iptc_values.push(iptc);
            wrote_iptc = true;
        }
    }
    if let Some(terms) = update.clean_usage_terms() {
        args.push(assign("XMP-xmpRights:UsageTerms", &terms)); // sans langue : les autres langues sont effacées
    }
    if let Some(email) = update.clean_author_email() {
        // Champ de la structure CreatorContactInfo : ExifTool fusionne avec la structure existante, les autres champs sont conservés.
        args.push(assign("XMP-iptcCore:CreatorWorkEmail", &email));
    }
    if let Some(lens) = update.clean_lens() {
        args.push(assign("XMP-exifEX:LensModel", &lens));
        args.push(assign("XMP-aux:Lens", &lens));
        if !matches!(target_of(image_path), Target::Sidecar) {
            args.push(assign("ExifIFD:LensModel", &lens));
        }
    }
    if let Some(make) = update.clean_camera_make() {
        args.push(assign("XMP-tiff:Make", &make));
        if !matches!(target_of(image_path), Target::Sidecar) {
            args.push(assign("IFD0:Make", &make));
        }
    }
    if let Some(model) = update.clean_camera_model() {
        args.push(assign("XMP-tiff:Model", &model));
        if !matches!(target_of(image_path), Target::Sidecar) {
            args.push(assign("IFD0:Model", &model));
        }
    }
    if let Some(focal) = update.clean_focal_length() {
        args.push(assign("XMP-exif:FocalLength", &focal));
        if !matches!(target_of(image_path), Target::Sidecar) {
            args.push(assign("ExifIFD:FocalLength", &focal));
        }
    }
    if iptc_values.iter().any(|value| !value.is_ascii()) { args.push("-IPTC:CodedCharacterSet=UTF8".to_string()); }
    if let Some(date) = &update.date {
        let in_file = !matches!(target_of(image_path), Target::Sidecar);
        let push_date_group = |args: &mut Vec<String>,
                               wrote_iptc: &mut bool,
                               dt: Option<&str>,
                               offset: Option<&Option<String>>,
                               xmp_tags: &[&str],
                               exif_tag: Option<&str>,
                               exif_offset_tag: Option<&str>,
                               iptc_tags: Option<(&str, &str)>| {
            match dt {
                Some(dt_str) => {
                    // `dt_str` is "YYYY-MM-DD HH:MM:SS" -> "YYYY:MM:DD HH:MM:SS"
                    let exif_dt = format!("{}:{}:{} {}", &dt_str[0..4], &dt_str[5..7], &dt_str[8..10], &dt_str[11..19]);
                    let offset_str = offset.and_then(|o| o.as_deref());
                    let xmp_dt = match offset_str {
                        Some(off) => format!("{exif_dt}{off}"),
                        None => exif_dt.clone(),
                    };
                    for tag in xmp_tags {
                        args.push(assign(tag, &xmp_dt));
                    }
                    if in_file {
                        if let Some(tag) = exif_tag {
                            args.push(assign(tag, &exif_dt));
                        }
                        if let (Some(off_tag), Some(off_opt)) = (exif_offset_tag, offset) {
                            args.push(assign(off_tag, off_opt.as_deref().unwrap_or("")));
                        }
                    }
                    if jpeg {
                        if let Some((d_tag, t_tag)) = iptc_tags {
                            let iptc_date = format!("{}:{}:{}", &dt_str[0..4], &dt_str[5..7], &dt_str[8..10]);
                            let iptc_time = match offset_str {
                                Some(off) => format!("{}{off}", &dt_str[11..19]),
                                None => dt_str[11..19].to_string(),
                            };
                            args.push(assign(d_tag, &iptc_date));
                            args.push(assign(t_tag, &iptc_time));
                            *wrote_iptc = true;
                        }
                    }
                }
                None => {
                    for tag in xmp_tags {
                        args.push(assign(tag, ""));
                    }
                    if in_file {
                        if let Some(tag) = exif_tag {
                            args.push(assign(tag, ""));
                        }
                        if let Some(off_tag) = exif_offset_tag {
                            args.push(assign(off_tag, ""));
                        }
                    }
                    if jpeg {
                        if let Some((d_tag, t_tag)) = iptc_tags {
                            args.push(assign(d_tag, ""));
                            args.push(assign(t_tag, ""));
                            *wrote_iptc = true;
                        }
                    }
                }
            }
        };

        push_date_group(
            &mut args,
            &mut wrote_iptc,
            date.date_taken.as_deref(),
            date.offset.as_ref(),
            &["XMP-exif:DateTimeOriginal", "XMP-photoshop:DateCreated"],
            Some("ExifIFD:DateTimeOriginal"),
            Some("ExifIFD:OffsetTimeOriginal"),
            Some(("IPTC:DateCreated", "IPTC:TimeCreated")),
        );
        if date.write_digitized || date.digitized_override.is_some() {
            let target = date.digitized_override.as_ref().unwrap_or(&date.date_taken);
            let off = date.digitized_offset_override.as_ref().or(date.offset.as_ref());
            push_date_group(
                &mut args,
                &mut wrote_iptc,
                target.as_deref(),
                off,
                &["XMP-xmp:CreateDate", "XMP-exif:DateTimeDigitized"],
                Some("ExifIFD:CreateDate"),
                Some("ExifIFD:OffsetTimeDigitized"),
                Some(("IPTC:DigitalCreationDate", "IPTC:DigitalCreationTime")),
            );
        }
        if date.write_modify || date.modify_override.is_some() {
            let target = date.modify_override.as_ref().unwrap_or(&date.date_taken);
            let off = date.modify_offset_override.as_ref().or(date.offset.as_ref());
            push_date_group(
                &mut args,
                &mut wrote_iptc,
                target.as_deref(),
                off,
                &["XMP-xmp:ModifyDate"],
                Some("IFD0:ModifyDate"),
                Some("ExifIFD:OffsetTime"),
                None,
            );
        }
    }
    if wrote_iptc { args.push("-Photoshop:IPTCDigest=new".to_string()); }
    // Coordonnées GPS (geolocation.rs) : XMP exif:GPS… et, quand le fichier lui-même est écrit (JPEG, HEIC), le bloc GPS de l'EXIF.
    if let Some(gps) = update.gps {
        let in_file = !matches!(target_of(image_path), Target::Sidecar);
        match gps {
            None => {
                args.push("-XMP-exif:GPS*=".to_string());
                if in_file { args.push("-GPS:All=".to_string()); }
            }
            Some((latitude, longitude)) => {
                args.push(assign("XMP-exif:GPSLatitude", &format!("{latitude:.7}")));
                args.push(assign("XMP-exif:GPSLongitude", &format!("{longitude:.7}")));
                if in_file {
                    args.push(assign("GPS:GPSLatitude", &format!("{:.7}", latitude.abs())));
                    args.push(assign("GPS:GPSLatitudeRef", if latitude < 0.0 { "S" } else { "N" }));
                    args.push(assign("GPS:GPSLongitude", &format!("{:.7}", longitude.abs())));
                    args.push(assign("GPS:GPSLongitudeRef", if longitude < 0.0 { "W" } else { "E" }));
                }
            }
        }
    }
    args
}

/// Le fichier lui-même est écrit (JPEG, HEIC), et pas un sidecar XMP : seul ce cas permet d'effacer le GPS de l'EXIF.
pub fn writes_in_file(image_path: &Path) -> bool {
    !matches!(target_of(image_path), Target::Sidecar)
}

/// Writes rating, color label and/or pick flag via `ExifTool`, acquiring `path_lock(image_path)`.
#[cfg(test)]
pub fn write_marking(image_path: &Path, edit: crate::exif::XmpEdit) -> std::io::Result<()> {
    let guard = path_lock(image_path);
    write_marking_locked(image_path, &guard, edit)
}

/// Writes rating, color label and/or pick flag while the caller already holds `path_lock(image_path)`.
pub(crate) fn write_marking_locked(
    image_path: &Path,
    guard: &std::sync::MutexGuard<'static, ()>,
    edit: crate::exif::XmpEdit,
) -> std::io::Result<()> {
    let crate::exif::XmpEdit { rating, label, pick } = edit;
    let mut args = Vec::new();
    let has_values = edit.adds_values();
    if let Some(rating) = rating {
        let rating = rating.clamp(0, 5);
        let microsoft_rating = match rating { 0 => 0, 1 => 1, 2 => 25, 3 => 50, 4 => 75, _ => 99 };
        args.push(assign("XMP-xmp:Rating", &rating.to_string()));
        args.push(assign("XMP-acdsee:Rating", &rating.to_string()));
        args.push(assign("XMP-microsoft:RatingPercent", &microsoft_rating.to_string()));
        if matches!(target_of(image_path), Target::Jpeg) {
            args.push(assign("EXIF:Rating", &rating.to_string()));
            args.push(assign("EXIF:RatingPercent", &microsoft_rating.to_string()));
        }
    }
    if let Some(label) = label {
        let number = label.and_then(crate::exif::color_to_urgency_and_digikam).map(|value| value.to_string()).unwrap_or_default();
        args.push(assign("XMP-xmp:Label", label.unwrap_or_default()));
        args.push(assign("XMP-photoshop:Urgency", &number));
        args.push(assign("XMP-digiKam:ColorLabel", &number));
    }
    if let Some(pick) = pick {
        let (digikam, xmpdm_pick, xmpdm_good) = crate::exif::pick_values(pick);
        args.push(assign("XMP-digiKam:PickLabel", &digikam.to_string()));
        args.push(assign("XMP-xmpDM:Pick", &xmpdm_pick.to_string()));
        args.push(assign("XMP-xmpDM:Good", xmpdm_good.unwrap_or_default())); // empty value removes the tag
    }
    if args.is_empty() { return Ok(()); }
    write_to_locked(image_path, guard, args, has_values, TouchedFields::from_edit(edit))
}

/// Arguments of a lossless rotation (see orientation.rs): XMP `tiff:Orientation` always, and in a JPEG the EXIF `Orientation` of IFD0 too.
/// Numeric values (`#`): `ExifTool` would otherwise expect the printed names ("Rotate 90 CW"…).
fn orientation_args(image_path: &Path, orientation: u32) -> Vec<String> {
    let mut args = vec![format!("-XMP-tiff:Orientation#={orientation}")];
    if matches!(target_of(image_path), Target::Jpeg) { args.push(format!("-IFD0:Orientation#={orientation}")); }
    args
}

/// Lossless rotation: only the orientation tags change (see `orientation_args`), the image data is never touched.
#[cfg(test)]
pub fn write_orientation(image_path: &Path, orientation: u32) -> std::io::Result<()> {
    write_to(image_path, orientation_args(image_path, orientation), true)
}

/// Lossless rotation when the caller already holds `path_lock(image_path)` (e.g. `rotate_photo` reading and writing atomically).
pub(crate) fn write_orientation_locked(
    image_path: &Path,
    guard: &std::sync::MutexGuard<'static, ()>,
    orientation: u32,
) -> std::io::Result<()> {
    write_to_locked(image_path, guard, orientation_args(image_path, orientation), true, TouchedFields::orientation())
}

#[cfg(test)]
#[path = "tests/exiftool.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/exiftool_rights.rs"]
mod rights_tests;
