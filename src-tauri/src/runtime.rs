//! Self-bootstrapping runtime: download the managed Chromix engine and optional
//! starter fingerprint library. Emits `runtime:progress` and `runtime:done`
//! events to the Tauri frontend.

use crate::engine::BrowserEngine;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use tauri::{Emitter, Manager, Window};
use tokio::io::AsyncWriteExt;

mod os;
mod swap;

// Extension updates measure the same disk before unpacking.
pub(crate) use os::free_bytes;

/// Version manifest (GitHub raw) — one tiny GET yields Chromix release metadata
/// and optional starter fingerprint archive metadata.
const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/monet88/MonetBrowser/main/runtime.json";
/// Whole-request budget for that GET. The window's first paint waits on
/// `runtime_status`, so being offline has to mean a quick "no manifest" instead
/// of a request the OS lets hang — a network that accepts the connection and
/// never answers, a captive portal, or dead DNS left the window empty (#114).
/// Kept short on purpose: giving up early only costs this launch its update
/// check, while waiting costs the operator a launcher that looks stuck.
const MANIFEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
const LAUNCHER_RELEASE_REPO: &str = "monet88/MonetBrowser";
/// Pinned Chromix Chromium version.
pub const CHROMIX_VERSION: &str = "157.0.8103.78";
const BUNDLED_MANIFEST_JSON: &str = include_str!("../../runtime.json");

fn active_engine_safe() -> BrowserEngine {
    crate::engine::active_engine()
}

fn active_managed_engine() -> BrowserEngine {
    crate::engine::active_managed_engine()
}

pub fn chromium_version_for(_engine: BrowserEngine) -> &'static str {
    CHROMIX_VERSION
}

pub fn active_chromium_version() -> &'static str {
    chromium_version_for(active_engine_safe())
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ArchiveSpec {
    pub key: String,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PlatformSpec {
    pub browser: ArchiveSpec,
}

fn chromix_platform_key() -> Option<&'static str> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some("mac-arm64");
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Some("win-x64");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Some("linux-x64");
    #[allow(unreachable_code)]
    None
}

fn chromix_label() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "Chromix browser engine (macOS arm64)";
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return "Chromix browser engine (Windows x64)";
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return "Chromix browser engine (Linux x64)";
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    return "Chromix browser engine";
}

fn host_spec_for(engine: BrowserEngine, remote: Option<&ChromixManifest>) -> Option<PlatformSpec> {
    match engine {
        BrowserEngine::Chromix => {
            let cm = remote.cloned().or_else(bundled_chromix_manifest)?;
            let ps = chromix_platform_spec(&cm)?;
            Some(PlatformSpec {
                browser: ArchiveSpec {
                    key: ps.asset.clone(),
                    label: chromix_label().into(),
                },
            })
        }
        BrowserEngine::Chrome => None,
    }
}

/// Runtime dir under the platform data dir; kept outside the launcher bundle.
pub fn runtime_dir() -> Result<PathBuf> {
    // A test gets an empty one under its own root, never the installed engine.
    #[cfg(test)]
    return Ok(crate::store::test_config_or_panic("runtime dir").join("runtime"));
    #[allow(unreachable_code)]
    Ok(dirs::data_dir()
        .context("platform data dir not available")?
        .join(crate::store::APP_DIR_NAME)
        .join("runtime"))
}

/// Live executable path for the managed engine (`Chromix`).
pub fn binary_for_engine(engine: BrowserEngine) -> Result<PathBuf> {
    if engine == BrowserEngine::Chrome {
        anyhow::bail!("Google Chrome is not a managed runtime binary");
    }
    let layout = layout_for(engine).context("Host platform has no managed engine archive")?;
    Ok(layout.live().join(&layout.binary))
}

pub fn is_engine_installed(engine: BrowserEngine) -> bool {
    binary_for_engine(engine).is_ok_and(|p| p.exists())
}

fn manifest_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("manifest.json"))
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct FingerprintsSpec {
    url: String,
    sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Manifest {
    fingerprints_etag: Option<String>,
    /// Verified SHA-256 hex digest of the installed Chromix archive.
    #[serde(default)]
    chromix_sha256: Option<String>,
    /// Installed Chromix version (e.g. `157.0.8103.78`).
    #[serde(default)]
    chromix_version: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct ChromixPlatformSpec {
    asset: String,
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct ChromixManifest {
    version: String,
    #[serde(default)]
    release_tag: Option<String>,
    #[serde(default)]
    platforms: std::collections::HashMap<String, ChromixPlatformSpec>,
}

fn bundled_chromix_manifest() -> Option<ChromixManifest> {
    let v: serde_json::Value = serde_json::from_str(BUNDLED_MANIFEST_JSON).ok()?;
    serde_json::from_value::<ChromixManifest>(v.get("chromix")?.clone())
        .ok()
        .filter(|c| !c.version.is_empty() && !c.platforms.is_empty())
}

fn chromix_platform_spec(cm: &ChromixManifest) -> Option<&ChromixPlatformSpec> {
    let key = chromix_platform_key()?;
    cm.platforms.get(key)
}

/// Chromium version of the engine actually on disk (ground truth), read from
/// the bundle layout: the macOS Framework `Versions/<ver>/` dir, the Windows
/// `<ver>.manifest` file. Returns `None` on Linux (no on-disk marker) — callers
/// fall back to the stored `installed_chromium_version`.
fn installed_engine_version_for(engine: BrowserEngine) -> Option<String> {
    let layout = layout_for(engine)?;
    swap::version_in(&layout.live(), layout.marker)
}

fn layout_for_spec(engine: BrowserEngine, spec: &PlatformSpec) -> Option<swap::Layout> {
    let base = runtime_dir().ok()?;
    match engine {
        BrowserEngine::Chromix => Some(swap::Layout::chromix(base, &spec.browser.key)),
        BrowserEngine::Chrome => None,
    }
}

/// The engine folder beside its staging folder and backup (swap.rs).
fn layout_for(engine: BrowserEngine) -> Option<swap::Layout> {
    let spec = host_spec_for(engine, None)?;
    layout_for_spec(engine, &spec)
}

/// Read-held while the GPU probe runs the engine, write-held while an install
/// replaces it: neither starts while the other is under way.
fn engine_gate() -> &'static tokio::sync::RwLock<()> {
    static G: OnceLock<tokio::sync::RwLock<()>> = OnceLock::new();
    G.get_or_init(|| tokio::sync::RwLock::new(()))
}

/// One install (or start-up sweep) at a time over the staging and backup folders.
fn install_lock() -> &'static tokio::sync::Mutex<()> {
    static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// The engine may be run now; `None` while an install has it.
pub fn engine_use() -> Option<tokio::sync::RwLockReadGuard<'static, ()>> {
    engine_gate().try_read().ok()
}

/// Set for the moment the engine folder is renamed; launches are refused then.
static SWAPPING: AtomicBool = AtomicBool::new(false);

pub fn swapping() -> bool {
    SWAPPING.load(Ordering::SeqCst)
}

pub const UPDATING: &str = "The MonetBrowser engine is being updated. Try again in a moment.";

/// Before the window asks anything: the engine put back if the launcher died
/// between the two renames of an update, or its record saved if it died just
/// after; leftovers removed in the background.
pub fn recover_at_start() {
    let layouts: Vec<(BrowserEngine, swap::Layout)> = [BrowserEngine::Chromix]
        .into_iter()
        .filter_map(|e| layout_for(e).map(|l| (e, l)))
        .collect();
    if layouts.is_empty() {
        return;
    }
    // A status call that got the lock first does the same.
    if let Ok(_one) = install_lock().try_lock() {
        for (engine, layout) in &layouts {
            recover_swap(layout, *engine);
        }
    }
    tauri::async_runtime::spawn(async move {
        let _one = install_lock().lock().await;
        let _ = tokio::task::spawn_blocking(move || {
            for (_, layout) in &layouts {
                swap::sweep(layout, &swap::Ops::real(layout));
            }
        })
        .await;
    });
}

/// What a swap cut short left, settled; held under `install_lock`.
fn recover_swap(layout: &swap::Layout, engine: BrowserEngine) {
    if swap::restore(layout, &swap::Ops::real(layout)) {
        eprintln!("[runtime] an interrupted engine update was undone; the previous engine is back");
    }
    // Stopped between the swap and its record: the record the journal carries
    // is saved now, or the engine on disk would be downloaded again.
    let Some(record) = swap::finished(layout) else { return };
    let mut m = load_manifest();
    apply_record_for(engine, &mut m, &record);
    if save_manifest(&m).is_ok() {
        swap::settle(layout);
        eprintln!("[runtime] the record of an engine update that was cut short is saved");
    }
}

/// The engine a swap put in, as the manifest keeps it.
fn apply_record_for(engine: BrowserEngine, m: &mut Manifest, r: &swap::Record) {
    if engine == BrowserEngine::Chromix {
        m.chromix_sha256 = Some(r.etag.clone());
        if r.version.is_some() {
            m.chromix_version = r.version.clone();
        }
    }
}

/// Why the last engine install did not finish, for the window to show.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct InstallError {
    /// download | space | extract | verify | busy | swap
    pub stage: String,
    pub message: String,
    /// Profiles running on the engine (stage `busy`), else 0.
    pub running_browsers: u32,
    /// Profile starts under way here (stage `busy`), else 0.
    #[serde(default)]
    pub starting: u32,
    /// The previous engine is installed and works.
    pub engine_kept: bool,
    /// Archive etag (else the version) the attempt was for.
    pub target: Option<String>,
    pub at_ms: u64,
}

fn install_error_path_for(engine: BrowserEngine) -> Result<PathBuf> {
    let name = if engine == BrowserEngine::Chromix {
        "install-error-chromix.json"
    } else {
        "install-error.json"
    };
    Ok(runtime_dir()?.join(name))
}

fn load_install_error_for(engine: BrowserEngine) -> Option<InstallError> {
    serde_json::from_str(&fs::read_to_string(install_error_path_for(engine).ok()?).ok()?).ok()
}

fn save_install_error_for(engine: BrowserEngine, e: &InstallError) {
    if let Ok(p) = install_error_path_for(engine) {
        let _ = fs::write(p, serde_json::to_string_pretty(e).unwrap_or_default());
    }
}

fn clear_install_error_for(engine: BrowserEngine) {
    if let Ok(p) = install_error_path_for(engine) {
        let _ = fs::remove_file(p);
    }
}

/// The `runtime:failed` payload: the stop, and whether its update is unpacked here already.
#[derive(Serialize, Clone)]
struct Failed<'a> {
    #[serde(flatten)]
    err: &'a InstallError,
    update_staged: bool,
}

#[cfg(test)]
mod install_error_tests {
    use super::*;

    #[test]
    fn a_record_from_before_reads_no_start_and_the_event_says_what_is_staged() {
        let old = r#"{"stage":"busy","message":"m","running_browsers":2,"engine_kept":true,"target":"e1","at_ms":1}"#;
        let err: InstallError = serde_json::from_str(old).unwrap();
        assert_eq!((err.running_browsers, err.starting), (2, 0));
        let starting = InstallError { starting: 1, running_browsers: 0, ..err };
        let told = serde_json::to_value(Failed { err: &starting, update_staged: true }).unwrap();
        assert_eq!(told["stage"], "busy");
        assert_eq!((told["starting"].as_u64(), told["running_browsers"].as_u64()), (Some(1), Some(0)));
        assert_eq!(told["update_staged"], true);
    }
}

#[cfg(test)]
mod gate_tests {
    use std::time::Duration;

    /// No GPU probe starts while an install holds the engine, and an install
    /// waits for a probe already running.
    #[tokio::test]
    async fn a_probe_and_an_install_never_overlap() {
        let install = super::engine_gate().write().await;
        assert!(super::engine_use().is_none(), "a probe started during an install");
        drop(install);

        let probe = super::engine_use().expect("no install under way");
        let waited = tokio::time::timeout(Duration::from_millis(200), super::engine_gate().write()).await;
        assert!(waited.is_err(), "the install did not wait for the probe");
        drop(probe);
        let install = tokio::time::timeout(Duration::from_secs(5), super::engine_gate().write()).await;
        assert!(install.is_ok(), "the install did not get the engine once the probe ended");
    }
}

/// Effective installed engine version. Trusts the version recorded at install
/// time (authoritative — written only after a successful download+extract) over
/// re-reading it off disk, whose layout varies per-OS and can carry stale files
/// from a previous version (a leftover `<old>.manifest` made Windows re-download
/// forever). On-disk detection is the fallback for legacy installs that predate
/// `installed_chromium_version`.
/// The managed engine build on disk for `engine`.
pub fn engine_version_for(engine: BrowserEngine) -> Option<String> {
    effective_installed_version_for(engine, &load_manifest())
}

/// The active managed engine build on disk. The GPU-caps probe keys its cache on it: a
/// Chromium bump can move ANGLE, and a stale extension list misjudges profiles.
pub fn engine_version() -> Option<String> {
    engine_version_for(active_managed_engine())
}

fn effective_installed_version_for(_engine: BrowserEngine, local: &Manifest) -> Option<String> {
    local
        .chromix_version
        .clone()
        .or_else(|| installed_engine_version_for(BrowserEngine::Chromix))
}

fn load_manifest() -> Manifest {
    let Ok(p) = manifest_path() else { return Manifest::default() };
    fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_manifest(m: &Manifest) -> Result<()> {
    use std::io::Write;
    let p = manifest_path()?;
    fs::create_dir_all(p.parent().unwrap())?;
    // Whole or not at all: a record cut short reads as no engine version.
    let tmp = p.with_file_name(format!(
        "manifest.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let write_res = (|| -> Result<()> {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(serde_json::to_string_pretty(m)?.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, &p) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[derive(Serialize, Clone, Debug)]
pub struct RuntimeStatus {
    pub installed: bool,
    pub binary_path: Option<PathBuf>,
    pub installed_browser_etag: Option<String>,
    pub remote_browser_etag: Option<String>,
    pub update_available: bool,
    pub spec: Option<PlatformSpec>,
    /// True once the fingerprint library bundle has been extracted.
    pub fingerprints_installed: bool,
    /// The published engine wants a newer launcher than this one. No engine
    /// update is offered while this is true — update the app first.
    pub needs_newer_launcher: bool,
    /// What the manifest asks for, when it asks for anything.
    pub min_launcher_version: Option<String>,
    pub launcher_version: String,
    /// Why the last install did not finish, while it still matters: an update
    /// is still due, or nothing is installed. `None` otherwise.
    pub install_error: Option<InstallError>,
    /// The update is downloaded, unpacked and checked; only the swap is left.
    pub update_staged: bool,
}

#[derive(Default)]
struct RemoteManifest {
    /// Pinned Chromix release metadata (falling back to bundled `runtime.json`).
    chromix: Option<ChromixManifest>,
    /// Optional starter fingerprint library archive (`{ url, sha256 }`).
    fingerprints: Option<FingerprintsSpec>,
}

fn manifest_url() -> String {
    std::env::var("MONET_MANIFEST_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| MANIFEST_URL.to_string())
}

/// Fetch the version manifest (GitHub raw). Empty when unreachable, refusing, or
/// out of budget — all three answer "no manifest", never an error, because
/// `runtime_status` renders the interface behind this call.
async fn fetch_manifest() -> RemoteManifest {
    fetch_manifest_at(&manifest_url(), MANIFEST_TIMEOUT).await
}

/// The fetch itself, address and budget passed in so a test can aim it at a
/// server that never answers.
async fn fetch_manifest_at(url: &str, budget: std::time::Duration) -> RemoteManifest {
    async fn inner(url: &str, budget: std::time::Duration) -> Option<RemoteManifest> {
        // One budget for connect + headers + body: reqwest hands the deadline on
        // to the response, so a server that stalls mid-answer is bounded too.
        let resp = reqwest::Client::new().get(url).timeout(budget).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let v: serde_json::Value = resp.json().await.ok()?;
        let chromix = v
            .get("chromix")
            .and_then(|c| serde_json::from_value::<ChromixManifest>(c.clone()).ok())
            .filter(|c| !c.version.is_empty() && !c.platforms.is_empty())
            .or_else(bundled_chromix_manifest);
        let fingerprints = v
            .get("fingerprints")
            .and_then(|f| serde_json::from_value::<FingerprintsSpec>(f.clone()).ok())
            .filter(|f| !f.url.trim().is_empty() && !f.sha256.trim().is_empty());
        Some(RemoteManifest {
            chromix,
            fingerprints,
        })
    }
    inner(url, budget).await.unwrap_or_default()
}

#[cfg(test)]
mod manifest_fetch_tests {
    /// #114: the first paint waits on this GET, so a server that accepts the
    /// connection and then says nothing has to end as "no manifest" within the
    /// budget — that silence, not a refused connection, is what hung the window.
    #[tokio::test]
    async fn a_server_that_never_answers_ends_as_no_manifest() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let held = tokio::spawn(async move {
            let _conn = listener.accept().await;
            std::future::pending::<()>().await;
        });

        let budget = std::time::Duration::from_millis(300);
        let started = std::time::Instant::now();
        let m = super::fetch_manifest_at(&format!("http://{addr}/runtime.json"), budget).await;
        let waited = started.elapsed();
        held.abort();

        assert!(m.chromix.is_none());
        assert!(m.fingerprints.is_none());
        assert!(waited < budget * 10, "the fetch waited {waited:?} on a silent server");
    }
}

/// Library ids dropped for another GPU: the Cedar capture (a PrimeOS tablet's bare driver string) became an RX 6800.
const RETIRED_TEMPLATES: &[(&str, &str)] = &[("linux-unknown-amdcedardr", "linux-navi21")];

/// The library id that took over a retired one.
pub(crate) fn retired_successor(id: &str) -> Option<&'static str> {
    RETIRED_TEMPLATES.iter().find(|(old, _)| *old == id).map(|(_, new)| *new)
}

/// This launcher's own version, as published.
fn launcher_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whether the published Chromix engine differs from the one on disk: version
/// or archive hash. Any one of them is enough, and an unknown local value is
/// not a mismatch.
fn engine_outdated_for(
    engine: BrowserEngine,
    local: &Manifest,
    remote: &RemoteManifest,
    _browser_key: &str,
) -> bool {
    match engine {
        BrowserEngine::Chromix => {
            let Some(cm) = remote.chromix.as_ref() else {
                return false;
            };
            let Some(ps) = chromix_platform_spec(cm) else {
                return false;
            };
            let version_moved = effective_installed_version_for(BrowserEngine::Chromix, local)
                .as_deref()
                .is_some_and(|v| v != cm.version);
            let hash_moved = local
                .chromix_sha256
                .as_deref()
                .is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case(&ps.sha256));
            version_moved || hash_moved
        }
        BrowserEngine::Chrome => false,
    }
}

fn fingerprints_dir_has_json() -> bool {
    crate::store::fingerprints_dir()
        .map(|d| {
            fs::read_dir(&d)
                .map(|it| {
                    it.flatten().any(|e| {
                        e.path().extension().and_then(|s| s.to_str()) == Some("json")
                    })
                })
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

fn fingerprints_present(local: &Manifest, remote: Option<&FingerprintsSpec>) -> bool {
    // When no starter fingerprint archive is published in runtime.json, seeding
    // is skipped and first run is never blocked waiting for an external CDN.
    let Some(spec) = remote else {
        return true;
    };
    local
        .fingerprints_etag
        .as_deref()
        .is_some_and(|e| e.eq_ignore_ascii_case(&spec.sha256))
        && fingerprints_dir_has_json()
}

fn status_from_manifest(
    engine: BrowserEngine,
    m: Manifest,
    manifest: RemoteManifest,
    offline: bool,
) -> RuntimeStatus {
    let remote_fp = if offline { None } else { manifest.fingerprints.as_ref() };
    if engine == BrowserEngine::Chrome {
        return RuntimeStatus {
            installed: false,
            binary_path: None,
            installed_browser_etag: None,
            remote_browser_etag: None,
            update_available: false,
            spec: None,
            fingerprints_installed: fingerprints_present(&m, remote_fp),
            needs_newer_launcher: false,
            min_launcher_version: None,
            launcher_version: launcher_version().to_string(),
            install_error: None,
            update_staged: false,
        };
    }

    let spec = host_spec_for(engine, manifest.chromix.as_ref());
    let layout = spec.as_ref().and_then(|s| layout_for_spec(engine, s));
    let installed = is_engine_installed(engine);
    let remote = match engine {
        BrowserEngine::Chromix if !offline => manifest
            .chromix
            .as_ref()
            .and_then(chromix_platform_spec)
            .map(|p| p.sha256.clone()),
        _ => None,
    };
    let installed_browser_etag = match engine {
        BrowserEngine::Chromix => m.chromix_sha256.clone(),
        BrowserEngine::Chrome => None,
    };
    let needs_newer_launcher = false;
    let update_available = !offline
        && installed
        && !needs_newer_launcher
        && spec
            .as_ref()
            .is_some_and(|s| engine_outdated_for(engine, &m, &manifest, &s.browser.key));
    let fingerprints_installed = fingerprints_present(&m, remote_fp);
    let install_error = load_install_error_for(engine).filter(|_| update_available || !installed);
    let update_staged = update_available
        && layout
            .as_ref()
            .and_then(swap::staged_note)
            .is_some_and(|s| remote.as_deref().is_none_or(|r| r.eq_ignore_ascii_case(&s.etag)));

    RuntimeStatus {
        installed,
        binary_path: if installed { binary_for_engine(engine).ok() } else { None },
        installed_browser_etag,
        remote_browser_etag: remote,
        update_available,
        spec,
        fingerprints_installed,
        needs_newer_launcher,
        min_launcher_version: None,
        launcher_version: launcher_version().to_string(),
        install_error,
        update_staged,
    }
}

/// Synchronous local status for `engine` (no network).
#[cfg(test)]
pub fn status_for(engine: BrowserEngine) -> RuntimeStatus {
    status_from_manifest(engine, load_manifest(), RemoteManifest::default(), true)
}

#[tauri::command]
pub async fn runtime_status() -> Result<RuntimeStatus, String> {
    let engine = active_engine_safe();
    if engine == BrowserEngine::Chrome {
        return Ok(status_from_manifest(
            engine,
            load_manifest(),
            RemoteManifest::default(),
            true,
        ));
    }
    let layout = layout_for(engine);
    // An update that could not put the previous engine back: tried again here,
    // off the async threads, unless an install (or the start's own try) has it.
    if let (Some(l), Ok(one)) = (layout.clone(), install_lock().try_lock()) {
        let _ = tokio::task::spawn_blocking(move || {
            let _one = one;
            recover_swap(&l, engine);
        })
        .await;
    }
    let m = load_manifest();
    let manifest = fetch_manifest().await;

    Ok(status_from_manifest(engine, m, manifest, false))
}

#[derive(Clone, Debug)]
enum DownloadSource {
    Chromix { url: String, sha256: String, size: u64 },
}

fn download_source_for(
    engine: BrowserEngine,
    _spec: &ArchiveSpec,
    manifest: &RemoteManifest,
) -> Result<DownloadSource, swap::Failure> {
    match engine {
        BrowserEngine::Chromix => {
            let cm = manifest
                .chromix
                .clone()
                .or_else(bundled_chromix_manifest)
                .ok_or_else(|| {
                    swap::Failure::new(
                        swap::Stage::Download,
                        "Chromix release metadata is missing from runtime.json.",
                    )
                })?;
            let ps = chromix_platform_spec(&cm).ok_or_else(|| {
                swap::Failure::new(
                    swap::Stage::Download,
                    "Host platform has no pinned Chromix release archive.",
                )
            })?;
            Ok(DownloadSource::Chromix {
                url: ps.url.clone(),
                sha256: ps.sha256.clone(),
                size: ps.size,
            })
        }
        BrowserEngine::Chrome => Err(swap::Failure::new(
            swap::Stage::Download,
            "Google Chrome cannot be installed by MonetBrowser.",
        )),
    }
}

enum InstallErr {
    RecordedSwap(String),
    Fatal(String),
}

impl InstallErr {
    fn into_message(self) -> String {
        match self {
            InstallErr::RecordedSwap(s) | InstallErr::Fatal(s) => s,
        }
    }
}

async fn install_engine_core(
    app: Option<&tauri::AppHandle>,
    engine: BrowserEngine,
    force: bool,
    with_fingerprints_and_migrate: bool,
) -> Result<(), InstallErr> {
    if engine == BrowserEngine::Chrome {
        return Err(InstallErr::Fatal(
            "Google Chrome cannot be installed by MonetBrowser.".into(),
        ));
    }
    let manifest = fetch_manifest().await;
    let spec = host_spec_for(engine, manifest.chromix.as_ref())
        .ok_or_else(|| InstallErr::Fatal("Host platform has no published browser engine archive".into()))?;
    let base = runtime_dir().map_err(|e| InstallErr::Fatal(e.to_string()))?;
    fs::create_dir_all(&base).map_err(|e| InstallErr::Fatal(e.to_string()))?;
    let layout = layout_for_spec(engine, &spec)
        .ok_or_else(|| InstallErr::Fatal("Host platform has no managed engine layout".into()))?;

    let one = install_lock().lock().await;
    // The engine as it was, should an earlier update have been cut short, and
    // the record read after that.
    let l = layout.clone();
    let _ = blocking(move || recover_swap(&l, engine)).await;
    let mut local = load_manifest();
    let installed_now = is_engine_installed(engine);
    // Manifest unreachable → don't force a re-download when already installed.
    let need_browser =
        force || !installed_now || engine_outdated_for(engine, &local, &manifest, &spec.browser.key);
    if need_browser {
        match swap_install_engine(app, engine, &spec.browser, &layout, &manifest, force).await {
            Ok(record) => {
                // Saved at once: the engine on disk is the new one, whatever fails next.
                apply_record_for(engine, &mut local, &record);
                match save_manifest(&local) {
                    Ok(()) => swap::settle(&layout),
                    // The journal keeps it for the next start.
                    Err(e) => eprintln!("[runtime] the engine is in, but its record could not be saved yet: {e}"),
                }
                clear_install_error_for(engine);
            }
            Err(f) => {
                drop(one);
                return Err(InstallErr::RecordedSwap(record_engine_failure(
                    app,
                    engine,
                    f,
                    &manifest,
                    &spec.browser.key,
                    &layout,
                )));
            }
        }
    }
    // The previous tree goes in the background, and a staged one nothing needs
    // (not knowable offline); what stays (a Windows lock) is swept at the next start.
    let reachable = manifest.chromix.is_some();
    let stale = !need_browser && reachable && layout.staging().exists();
    if need_browser || stale {
        let l = layout.clone();
        tauri::async_runtime::spawn(async move {
            let _one = install_lock().lock().await;
            let _ = tokio::task::spawn_blocking(move || {
                if !swap::cleanup(&l, &swap::Ops::real(&l)) {
                    eprintln!("[runtime] an earlier engine could not be removed yet; it goes at the next start");
                }
            })
            .await;
        });
    }
    drop(one);

    if !with_fingerprints_and_migrate {
        if let Some(app) = app {
            let _ = app.emit("runtime:done", ());
        }
        return Ok(());
    }

    // Optional starter fingerprint seed: skipped cleanly when absent in manifest
    // or when the verified SHA-256 already matches; leaves user-added files intact.
    let fp_etag = install_fingerprints(
        app,
        force,
        local.fingerprints_etag.as_deref(),
        manifest.fingerprints.as_ref(),
    )
    .await
    .map_err(|e| InstallErr::Fatal(e.to_string()))?
    .or(local.fingerprints_etag.clone());

    {
        let _one = install_lock().lock().await;
        let mut latest = load_manifest();
        latest.fingerprints_etag = fp_etag;
        save_manifest(&latest).map_err(|e| InstallErr::Fatal(e.to_string()))?;
    }

    if let Some(app) = app {
        let _ = app.emit("runtime:done", ());
    }
    Ok(())
}

#[tauri::command]
pub async fn runtime_install(window: Window, force: bool) -> Result<RuntimeStatus, String> {
    let engine = active_managed_engine();
    match install_engine_core(Some(window.app_handle()), engine, force, true).await {
        Ok(()) => runtime_status().await,
        Err(InstallErr::RecordedSwap(_)) if is_engine_installed(engine) => runtime_status().await,
        Err(err) => Err(err.into_message()),
    }
}

/// On-demand managed engine installer (`Chromix`).
pub async fn install_engine(app: &tauri::AppHandle, engine: BrowserEngine) -> Result<()> {
    install_engine_core(Some(app), engine, false, false)
        .await
        .map_err(|e| anyhow::anyhow!(e.into_message()))
}

fn record_engine_failure(
    app: Option<&tauri::AppHandle>,
    engine: BrowserEngine,
    f: swap::Failure,
    manifest: &RemoteManifest,
    _key: &str,
    layout: &swap::Layout,
) -> String {
    let kept = is_engine_installed(engine);
    let bundled_chromix = bundled_chromix_manifest();
    let target = match engine {
        BrowserEngine::Chromix => manifest
            .chromix
            .as_ref()
            .or(bundled_chromix.as_ref())
            .and_then(|cm| {
                chromix_platform_spec(cm)
                    .map(|p| p.sha256.clone())
                    .or_else(|| Some(cm.version.clone()))
            }),
        BrowserEngine::Chrome => None,
    };
    let err = InstallError {
        stage: f.stage.name().to_string(),
        message: f.message,
        running_browsers: f.browsers,
        starting: f.starting,
        engine_kept: kept,
        target: target.clone(),
        at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
    };
    eprintln!("[runtime] engine install stopped at {}: {}", err.stage, err.message);
    save_install_error_for(engine, &err);
    let update_staged = swap::staged_note(layout)
        .is_some_and(|s| target.as_deref().is_none_or(|e| e.eq_ignore_ascii_case(&s.etag)));
    if let Some(app) = app {
        let _ = app.emit("runtime:failed", Failed { err: &err, update_staged });
    }
    err.message
}

/// Runs `f` off the async threads; a step that panicked is a failure.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, swap::Failure> {
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        swap::Failure::new(swap::Stage::Extract, format!("The engine install stopped: {e}"))
    })
}

/// Clears `SWAPPING` however the swap ends.
struct Swapping;

impl Swapping {
    fn on() -> Swapping {
        SWAPPING.store(true, Ordering::SeqCst);
        Swapping
    }
}

impl Drop for Swapping {
    fn drop(&mut self) {
        SWAPPING.store(false, Ordering::SeqCst);
    }
}

/// The engine archive downloaded (or kept from an earlier try), unpacked beside
/// the live engine, checked and swapped in (#122). Nothing installed is touched
/// before the swap, and the swap puts the previous engine back if it fails.
async fn swap_install_engine(
    app: Option<&tauri::AppHandle>,
    engine: BrowserEngine,
    spec: &ArchiveSpec,
    layout: &swap::Layout,
    manifest: &RemoteManifest,
    force: bool,
) -> Result<swap::Record, swap::Failure> {
    let source = download_source_for(engine, spec, manifest)?;
    let wanted = match &source {
        DownloadSource::Chromix { sha256, .. } => Some(sha256.clone()),
    };
    // Kept from an earlier try only while it is what the manifest offers now.
    let fits = move |etag: &str| !force && wanted.as_deref().is_none_or(|w| w.eq_ignore_ascii_case(etag));
    // A GPU probe under way finishes first; none starts until this is done.
    let _gate = engine_gate().write().await;
    let l = layout.clone();
    let kept = blocking(move || swap::staged(&l)).await.ok().flatten();
    let staged = match kept.filter(|s| fits(&s.etag)) {
        Some(s) => {
            progress(app, spec, "extract", 0, 0, 100);
            s
        }
        None => {
            // An unfinished or outdated tree goes before the download: its room counts.
            let l = layout.clone();
            blocking(move || swap::drop_staging(&l, &swap::Ops::real(&l))).await??;
            let l = layout.clone();
            let dl = match blocking(move || swap::downloaded(&l)).await.ok().flatten().filter(|d| fits(&d.etag)) {
                Some(d) => d,
                None => download_engine_with(app, spec, layout, &source).await?,
            };
            progress(app, spec, "extract", dl.size, dl.size, 100);
            let l = layout.clone();
            blocking(move || swap::stage(&l, &dl, &swap::Ops::real(&l))).await??
        }
    };
    // The manifest's version; the tree's own marker when the manifest cannot be read.
    let bundled_chromix = bundled_chromix_manifest();
    let version = manifest
        .chromix
        .as_ref()
        .or(bundled_chromix.as_ref())
        .map(|c| c.version.clone())
        .or(staged.version)
        .or_else(|| Some(CHROMIX_VERSION.to_string()));
    let record = swap::Record { etag: staged.etag.clone(), version, build: None };
    // Launches are refused while the folder moves; one under way refuses the swap.
    let _swapping = Swapping::on();
    let (l, r) = (layout.clone(), record.clone());
    blocking(move || swap::swap(&l, &swap::Ops::real(&l), &r)).await??;
    Ok(record)
}

/// Streams the engine archive into `<key>.part` and keeps it as the download.
/// Refused before a byte is written when the disk cannot hold it unpacked too.
async fn download_engine_with(
    app: Option<&tauri::AppHandle>,
    spec: &ArchiveSpec,
    layout: &swap::Layout,
    source: &DownloadSource,
) -> Result<swap::Downloaded, swap::Failure> {
    swap::drop_download(layout);
    let ops = swap::Ops::real(layout);
    let room = |total: u64| {
        let need = total.saturating_mul(1 + swap::UNPACK_GUESS).saturating_add(swap::SPACE_MARGIN);
        swap::room(&ops, &layout.base, need)
    };
    let (url, expected_size, expected_sha256) = match source {
        DownloadSource::Chromix { url, sha256, size } => {
            (url.clone(), (*size > 0).then_some(*size), Some(sha256.as_str()))
        }
    };
    let etag = match fetch_from_url(app, &url, spec, &layout.part(), expected_size, expected_sha256, room).await {
        Ok(etag) => etag,
        Err(e) => {
            let _ = fs::remove_file(layout.part());
            return Err(match e.downcast::<swap::Failure>() {
                Ok(f) => f,
                Err(e) => swap::Failure::new(
                    swap::Stage::Download,
                    format!("Downloading the engine failed ({e:#}). The engine you have was not touched."),
                ),
            });
        }
    };
    swap::keep_download(layout, &etag).map_err(|e| {
        swap::Failure::new(swap::Stage::Download, format!("Could not keep the downloaded engine: {e}"))
    })
}

fn progress(
    app: Option<&tauri::AppHandle>,
    spec: &ArchiveSpec,
    phase: &str,
    received: u64,
    total: u64,
    percent: u64,
) {
    let Some(app) = app else { return };
    let _ = app.emit(
        "runtime:progress",
        serde_json::json!({
            "label": spec.label,
            "phase": phase,
            "received": received,
            "total": total,
            "percent": percent,
        }),
    );
}

fn collect_json_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for ent in fs::read_dir(root)? {
        let ent = ent?;
        let p = ent.path();
        if ent.file_type()?.is_dir() {
            collect_json_files(&p, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("json") {
            out.push(p);
        }
    }
    Ok(())
}

/// Download + seed optional starter fingerprint library when configured in `runtime.json`.
/// Skips cleanly with `Ok(None)` when absent; leaves user-added files intact.
async fn install_fingerprints(
    app: Option<&tauri::AppHandle>,
    force: bool,
    local_etag: Option<&str>,
    remote: Option<&FingerprintsSpec>,
) -> Result<Option<String>> {
    let Some(fp) = remote else {
        return Ok(None);
    };
    if !force
        && local_etag.is_some_and(|local| local.eq_ignore_ascii_case(&fp.sha256))
        && fingerprints_dir_has_json()
    {
        return Ok(None);
    }

    let dir = crate::store::fingerprints_dir()?;
    let spec = ArchiveSpec {
        key: "fingerprints.zip".into(),
        label: "Fingerprint library".into(),
    };
    // Stage outside fingerprints_dir to keep any zip wrapper dir out of the library.
    let staging = dir.join(".staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let zip = staging.join("fingerprints.zip.part");
    let res = async {
        let sha = fetch_from_url(app, &fp.url, &spec, &zip, None, Some(&fp.sha256), |_| Ok(())).await?;
        progress(app, &spec, "extract", 0, 0, 100);
        let (z, s) = (zip.clone(), staging.clone());
        tokio::task::spawn_blocking(move || swap::unzip(&z, &s)).await??;
        let _ = fs::remove_file(&zip);

        let mut json_files = Vec::new();
        collect_json_files(&staging, &mut json_files)?;
        let mut added = 0;
        let mut overwritten = 0;
        for p in json_files {
            let Some(fname) = p.file_name() else { continue };
            let dst = dir.join(fname);
            let existed = dst.exists();
            fs::copy(&p, &dst)?;
            if existed { overwritten += 1; } else { added += 1; }
        }
        for (old, _) in RETIRED_TEMPLATES {
            let _ = fs::remove_file(dir.join(format!("{old}.json")));
        }
        eprintln!("[runtime] fingerprints sync: added={added} overwritten={overwritten}");
        Ok(Some(sha))
    }
    .await;
    let _ = fs::remove_dir_all(&staging);
    res
}

/// Streams `url` into `part`, emitting `runtime:progress`. `room` vets the
/// size before a byte is written. Returns the ETag (or verified lowercase SHA-256).
async fn fetch_from_url(
    app: Option<&tauri::AppHandle>,
    url: &str,
    spec: &ArchiveSpec,
    part: &Path,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    room: impl Fn(u64) -> Result<(), swap::Failure>,
) -> Result<String> {
    let mut resp = reqwest::Client::new().get(url).send().await?.error_for_status()?;
    let announced = resp.content_length();
    let total = announced.or(expected_size).unwrap_or(0);
    if total > 0 {
        room(total)?;
    }
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim_matches('"').to_string())
        .unwrap_or_default();

    let mut out = tokio::fs::File::create(part).await?;
    let mut hasher = expected_sha256.map(|_| Sha256::new());
    let mut received: u64 = 0;
    let mut last_pct: u64 = u64::MAX;
    while let Some(chunk) = resp.chunk().await? {
        out.write_all(&chunk).await?;
        if let Some(h) = hasher.as_mut() {
            h.update(&chunk);
        }
        received += chunk.len() as u64;
        // Emit once per integer percent.
        let pct = if total > 0 {
            (received.saturating_mul(100) / total).min(100)
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            progress(app, spec, "download", received, total, pct);
        }
    }
    out.flush().await?;
    out.sync_all().await?;
    // A connection cut mid-body still ends as a 200: the announced length says so.
    if let Some(cl) = announced {
        if cl > 0 && received != cl {
            anyhow::bail!("the download stopped at {received} of {cl} bytes");
        }
    }
    if let (Some(expected), Some(h)) = (expected_sha256, hasher) {
        let actual: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(swap::Failure::new(
                swap::Stage::Verify,
                format!(
                    "The downloaded engine archive failed SHA-256 verification (expected {expected}, got {actual}). The engine you have was not touched."
                ),
            )
            .into());
        }
        return Ok(expected.to_ascii_lowercase());
    }
    Ok(etag)
}

/// First-4-bytes magic check; matches ELF + every Mach-O flavour.
#[cfg(unix)]
fn fix_unix_exec_bits(root: &Path) {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    const MAGIC: &[[u8; 4]] = &[
        [0x7f, b'E', b'L', b'F'],                              // ELF
        [0xfe, 0xed, 0xfa, 0xcf], [0xcf, 0xfa, 0xed, 0xfe],   // Mach-O 64 BE/LE
        [0xfe, 0xed, 0xfa, 0xce], [0xce, 0xfa, 0xed, 0xfe],   // Mach-O 32 BE/LE
        [0xca, 0xfe, 0xba, 0xbe], [0xbe, 0xba, 0xfe, 0xca],   // Mach-O universal
    ];
    fn walk(dir: &Path, magic: &[[u8; 4]]) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for ent in entries.flatten() {
            let p = ent.path();
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() { continue; }
            if ft.is_dir() { walk(&p, magic); continue; }
            if !ft.is_file() { continue; }
            let mut head = [0u8; 4];
            let Ok(mut f) = fs::File::open(&p) else { continue };
            if f.read_exact(&mut head).is_err() { continue; }
            if !magic.iter().any(|m| *m == head) { continue; }
            if let Ok(meta) = fs::metadata(&p) {
                let mut perm = meta.permissions();
                perm.set_mode(perm.mode() | 0o111);
                let _ = fs::set_permissions(&p, perm);
            }
        }
    }
    walk(root, MAGIC);
}

// ---- launcher self-update check ----

#[derive(Serialize, Clone, Debug)]
pub struct LauncherVersionInfo {
    pub current: String,
    pub latest: Option<String>,
    pub update_available: bool,
    pub release_url: Option<String>,
}

fn norm_ver(v: &str) -> &str {
    v.strip_prefix('v').unwrap_or(v)
}

/// Best-effort SemVer compare, lex fallback per component.
fn is_newer(latest: &str, current: &str) -> bool {
    let a: Vec<_> = norm_ver(latest).split('.').collect();
    let b: Vec<_> = norm_ver(current).split('.').collect();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or("0");
        let y = b.get(i).copied().unwrap_or("0");
        match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(xn), Ok(yn)) => {
                if xn != yn { return xn > yn; }
            }
            _ => {
                if x != y { return x > y; }
            }
        }
    }
    false
}

#[tauri::command]
pub async fn launcher_update_check(app: tauri::AppHandle) -> Result<LauncherVersionInfo, String> {
    let current = app.package_info().version.to_string();

    let url = format!("https://api.github.com/repos/{LAUNCHER_RELEASE_REPO}/releases/latest");
    let client = match reqwest::Client::builder()
        .user_agent(format!("monetbrowser/{current}"))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        }).map_err(|_: String| e.to_string()),
    };

    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await;
    let Ok(resp) = resp else {
        return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        });
    };
    if !resp.status().is_success() {
        // 404/403 etc → report unknown rather than scare the user.
        return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        });
    }
    let body: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(_) => return Ok(LauncherVersionInfo {
            current, latest: None, update_available: false, release_url: None,
        }),
    };
    let latest = body.get("tag_name").and_then(|v| v.as_str()).map(String::from);
    let release_url = body.get("html_url").and_then(|v| v.as_str()).map(String::from);
    let update_available = match &latest {
        Some(l) => is_newer(l, &current),
        None => false,
    };
    Ok(LauncherVersionInfo { current, latest, update_available, release_url })
}

#[cfg(test)]
mod chromix_runtime_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn bundled_chromix_manifest_matches_pinned_v157() {
        let cm = bundled_chromix_manifest().expect("bundled runtime.json has chromix block");
        assert_eq!(cm.version, CHROMIX_VERSION);
        assert_eq!(cm.release_tag.as_deref(), Some("v157.0.8103.78"));
        let win = cm.platforms.get("win-x64").expect("win-x64");
        assert_eq!(win.asset, "chromix-win-x64.zip");
        assert_eq!(
            win.sha256,
            "ba5be91a09df9648f665ae9a6b680b512568543b3e46518aff46e0b5cab98557"
        );
        assert_eq!(win.size, 216671038);
        let mac = cm.platforms.get("mac-arm64").expect("mac-arm64");
        assert_eq!(mac.asset, "chromix-mac-arm64.zip");
        assert_eq!(
            mac.sha256,
            "10ba5c73f41b0bed6cdde8f4e0fab8c1515a3b67a18d884b05c78d6f6379d708"
        );
        assert_eq!(mac.size, 215468069);
        let lin = cm.platforms.get("linux-x64").expect("linux-x64");
        assert_eq!(lin.asset, "chromix-linux-x64.zip");
        assert_eq!(
            lin.sha256,
            "d87a3260d0395bc3388c49f5d07a09bb239cc43a1a6462e6a37f8c15859aaf9b"
        );
        assert_eq!(lin.size, 259359983);
    }

    async fn serve_once_responses(responses: Vec<String>) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for resp in responses {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        addr
    }

    #[tokio::test]
    async fn chromix_manifest_falls_back_when_remote_lacks_chromix_and_uses_override_when_present() {
        let body_no_chromix = r#"{}"#;
        let resp1 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body_no_chromix.len(),
            body_no_chromix
        );
        let addr1 = serve_once_responses(vec![resp1]).await;
        let m1 = fetch_manifest_at(&format!("http://{addr1}/runtime.json"), std::time::Duration::from_secs(2)).await;
        assert_eq!(m1.chromix, bundled_chromix_manifest());
        assert_eq!(m1.fingerprints, None);

        let body_custom = r#"{"chromix":{"version":"157.0.9999.1","release_tag":"v157.0.9999.1","platforms":{"win-x64":{"asset":"c.zip","url":"https://example.test/c.zip","sha256":"abcd","size":123}}},"fingerprints":{"url":"https://example.test/fp.zip","sha256":"deadbeef"}}"#;
        let resp2 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body_custom.len(),
            body_custom
        );
        let addr2 = serve_once_responses(vec![resp2]).await;
        let m2 = fetch_manifest_at(&format!("http://{addr2}/runtime.json"), std::time::Duration::from_secs(2)).await;
        assert_eq!(m2.chromix.as_ref().map(|c| c.version.as_str()), Some("157.0.9999.1"));
        assert_eq!(
            m2.fingerprints,
            Some(FingerprintsSpec {
                url: "https://example.test/fp.zip".into(),
                sha256: "deadbeef".into(),
            })
        );
    }

    #[tokio::test]
    async fn chromix_sha256_mismatch_deletes_part_fails_at_verify_and_keeps_live_engine() {
        let dir = std::env::temp_dir().join(format!("monet-chromix-sha-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let layout = swap::Layout::chromix(dir.clone(), "chromix-test.zip");
        let live_bin = layout.live().join(&layout.binary);
        fs::create_dir_all(live_bin.parent().unwrap()).unwrap();
        fs::write(&live_bin, b"live-chromix-binary").unwrap();

        let payload = b"corrupted-zip-bytes";
        let redirect = "HTTP/1.1 302 Found\r\nLocation: /payload.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        let body_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            std::str::from_utf8(payload).unwrap()
        );
        let addr = serve_once_responses(vec![redirect, body_resp]).await;

        let spec = ArchiveSpec {
            key: "chromix-test.zip".into(),
            label: "Chromix".into(),
        };
        let source = DownloadSource::Chromix {
            url: format!("http://{addr}/release.zip"),
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".into(),
            size: payload.len() as u64,
        };
        let err = download_engine_with(None, &spec, &layout, &source)
            .await
            .unwrap_err();
        assert_eq!(err.stage, swap::Stage::Verify);
        assert!(!layout.part().exists(), ".part must be deleted on SHA-256 mismatch");
        assert!(!layout.archive().exists(), ".download must not be kept on mismatch");
        assert_eq!(fs::read(&live_bin).unwrap(), b"live-chromix-binary");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn chromix_sha256_match_follows_redirect_and_keeps_download() {
        let dir = std::env::temp_dir().join(format!("monet-chromix-ok-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let layout = swap::Layout::chromix(dir.clone(), "chromix-test.zip");

        let payload = b"valid-chromix-archive-bytes";
        let expected_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let redirect = "HTTP/1.1 302 Found\r\nLocation: /payload.zip\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        let body_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            std::str::from_utf8(payload).unwrap()
        );
        let addr = serve_once_responses(vec![redirect, body_resp]).await;

        let spec = ArchiveSpec {
            key: "chromix-test.zip".into(),
            label: "Chromix".into(),
        };
        let source = DownloadSource::Chromix {
            url: format!("http://{addr}/release.zip"),
            sha256: expected_sha.to_uppercase(),
            size: payload.len() as u64,
        };
        let dl = download_engine_with(None, &spec, &layout, &source)
            .await
            .unwrap();
        assert_eq!(dl.etag, expected_sha);
        assert_eq!(dl.size, payload.len() as u64);
        assert!(layout.archive().exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn optional_fingerprints_absent_skips_seeding_without_blocking_first_run() {
        let _root = crate::store::test_root("fp-absent");
        let status = status_from_manifest(BrowserEngine::Chromix, Manifest::default(), RemoteManifest::default(), false);
        assert!(status.fingerprints_installed, "absent optional fingerprints must not block FirstRunGate");
        let got = install_fingerprints(None, false, None, None).await.unwrap();
        assert_eq!(got, None);
        assert!(!fingerprints_dir_has_json());
    }

    #[tokio::test]
    async fn optional_fingerprints_present_downloads_verifies_sha256_and_seeds_dir() {
        let _root = crate::store::test_root("fp-seed");
        let mut zip_bytes = Vec::new();
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_bytes));
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            z.start_file("monet-fingerprints/win11.json", o).unwrap();
            z.write_all(br#"{"name":"Win11 Starter"}"#).unwrap();
            z.finish().unwrap();
        }
        let expected_sha: String = Sha256::digest(&zip_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            zip_bytes.len()
        )
        .into_bytes();
        resp.extend_from_slice(&zip_bytes);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            }
        });

        let fp_spec = FingerprintsSpec {
            url: format!("http://{addr}/fingerprints.zip"),
            sha256: expected_sha.clone(),
        };
        let remote = RemoteManifest {
            chromix: bundled_chromix_manifest(),
            fingerprints: Some(fp_spec.clone()),
        };
        let before = status_from_manifest(BrowserEngine::Chromix, Manifest::default(), remote, false);
        assert!(!before.fingerprints_installed);

        let got = install_fingerprints(None, false, None, Some(&fp_spec)).await.unwrap();
        assert_eq!(got.as_deref(), Some(expected_sha.as_str()));
        assert!(crate::store::fingerprints_dir().unwrap().join("win11.json").is_file());

        // Matching local sha256 skips re-download.
        let skipped = install_fingerprints(None, false, Some(&expected_sha), Some(&fp_spec)).await.unwrap();
        assert_eq!(skipped, None);

        let remote_after = RemoteManifest {
            chromix: bundled_chromix_manifest(),
            fingerprints: Some(fp_spec),
        };
        let local_after = Manifest { fingerprints_etag: Some(expected_sha), ..Default::default() };
        let after = status_from_manifest(BrowserEngine::Chromix, local_after, remote_after, false);
        assert!(after.fingerprints_installed);
    }

    #[test]
    fn chromix_manifest_updates_chromix_fields_and_detects_outdated_hash() {
        let mut m = Manifest::default();
        let rec = swap::Record {
            etag: "chromix-sha-1".into(),
            version: Some(CHROMIX_VERSION.into()),
            build: None,
        };
        apply_record_for(BrowserEngine::Chromix, &mut m, &rec);
        assert_eq!(m.chromix_sha256.as_deref(), Some("chromix-sha-1"));
        assert_eq!(m.chromix_version.as_deref(), Some(CHROMIX_VERSION));

        let Some(cm) = bundled_chromix_manifest() else { return };
        let remote = RemoteManifest { chromix: Some(cm), ..Default::default() };
        if chromix_platform_key().is_some() {
            assert!(engine_outdated_for(BrowserEngine::Chromix, &m, &remote, "chromix"));
        }
    }
}
