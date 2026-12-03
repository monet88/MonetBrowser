//! A live end-to-end check of teams and personal sync, by hand: the real
//! team-server binary over plain http by IP, launcher "devices" as separate
//! processes (this test binary started again, each with a data root and a
//! device id of its own, driving the same functions the Tauri commands call),
//! the real browser engine started by the launcher's own launch code, a local
//! test site, a local HTTP proxy, and CDP to look inside the browser.
//!
//! Ignored, and a no-op unless pointed at a server binary and an engine:
//!
//! ```text
//! SHARDX_LIVE_SERVER=team-server/target/debug/shardbrowser-team-server \
//! SHARDX_ENGINE=/path/to/ShardX.app \
//! cargo test --lib live_e2e::run -- --ignored --nocapture
//! ```
//!
//! Optional: `SHARDX_LIVE_OUT` (roots, logs, evidence.json/.md; a temp dir
//! otherwise), `SHARDX_LIVE_FINGERPRINT` (a library fingerprint JSON;
//! otherwise `profiles/examples/mac-m2-air13.json` above the engine) and
//! `SHARDX_LIVE_ONLY` (scenario ids, comma-separated, e.g. `D1,T4`; T1 to T3
//! always run, the rest lean on them). Browsers open headed, started as the
//! local API starts them (with CDP); every scenario's checks and evidence go
//! to `evidence.md`, and a failed check does not stop the run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const ENV_SERVER: &str = "SHARDX_LIVE_SERVER";
const ENV_ENGINE: &str = "SHARDX_ENGINE";
const ENV_OUT: &str = "SHARDX_LIVE_OUT";
const ENV_FP: &str = "SHARDX_LIVE_FINGERPRINT";
const ENV_ROLE: &str = "SHARDX_LIVE_ROLE";
const ENV_ROOT: &str = "SHARDX_LIVE_ROOT";
const ENV_NAME: &str = "SHARDX_LIVE_NAME";
const ENV_ENGINE_KIND: &str = "SHARDX_LIVE_ENGINE_KIND";
const ENV_CHROMIX_ZIP: &str = "SHARDX_CHROMIX_ZIP";
/// A device's answers on stdout start with this; everything else is its log.
const MARK: &str = "@@LIVE ";
/// The library fingerprint every device creates its profiles from.
const FP_ID: &str = "live-mac";

fn live_engine_kind() -> crate::engine::BrowserEngine {
    match std::env::var(ENV_ENGINE_KIND).as_deref() {
        Ok("shardx") => crate::engine::BrowserEngine::ShardX,
        Ok("chrome") => crate::engine::BrowserEngine::Chrome,
        _ => crate::engine::BrowserEngine::Chromix,
    }
}

/// The executable inside an app bundle, or the path as given.
fn engine_binary(p: &Path) -> PathBuf {
    if p.extension().is_some_and(|e| e == "app") {
        let chromix = p.join("Contents").join("MacOS").join("Chromium");
        if chromix.is_file() {
            return chromix;
        }
        p.join("Contents").join("MacOS").join("ShardX")
    } else {
        p.to_path_buf()
    }
}

/// `profiles/examples/mac-m2-air13.json` in a folder above the engine.
fn fingerprint_near(engine: &Path) -> Option<PathBuf> {
    engine.ancestors().map(|a| a.join("profiles/examples/mac-m2-air13.json")).find(|p| p.is_file())
}

fn default_fingerprint_json() -> String {
    json!({
        "name": "Live Windows 11",
        "timezone": "America/New_York",
        "icu_locale": "en-US",
        "webrtc": "auto",
        "navigator": {
            "user_agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36",
            "platform": "Win32",
            "hardware_concurrency": 8,
            "device_memory": 8,
            "language": "en-US",
            "platform_version": "15.0.0"
        },
        "client_hints": {
            "platform_version": "15.0.0"
        },
        "screen": {
            "width": 1920,
            "height": 1080,
            "avail_width": 1920,
            "avail_height": 1032,
            "color_depth": 24,
            "device_pixel_ratio": 1,
            "refresh_rate": 60
        },
        "media_devices": { "audio_input_count": 1, "audio_output_count": 1, "video_input_count": 1 },
        "geolocation": { "mode": "auto" },
        "webgl": { "vendor": "Google Inc. (NVIDIA)", "renderer": "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11)" },
        "noise": {
            "canvas": { "enabled": true, "seed": 12345 },
            "audio": { "enabled": true, "seed": 12346 },
            "webgl": { "enabled": true, "seed": 12347 }
        },
        "blocked_ports": []
    }).to_string()
}

/// An invite as the join form splits it: the address, and the token after "#".
fn split_invite(text: &str) -> Option<(String, String)> {
    let s = text.trim();
    let at = ["#stm_", "#eyJ"].iter().filter_map(|m| s.find(m)).min()?;
    (at > 0).then(|| (s[..at].to_string(), s[at + 1..].to_string()))
}

// =====================================================================
// The device: one launcher, driven over stdin/stdout.
// =====================================================================

mod device {
    use super::*;

    static T0: OnceLock<Instant> = OnceLock::new();
    static EVENTS: Mutex<Vec<Value>> = Mutex::new(Vec::new());

    fn ms() -> u64 {
        T0.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    /// What the launcher tells its windows, kept for the harness to read.
    fn record(event: &str, payload: Value) {
        let e = json!({ "t": ms(), "event": event, "payload": payload });
        EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push(e);
    }

    fn say(v: Value) {
        println!("{MARK}{v}");
    }

    fn val<T: serde::Serialize>(v: T) -> Value {
        serde_json::to_value(v).unwrap_or(Value::Null)
    }

    /// The space's edition, as the window sends it with every write.
    fn epoch() -> Option<u64> {
        Some(crate::team::space_epoch())
    }

    fn team() -> Result<String, String> {
        crate::team::active_team().ok_or_else(|| "harness: not in a team space".to_string())
    }

    fn s(a: &Value, k: &str) -> String {
        a.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
    }

    fn from<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, String> {
        serde_json::from_value(v.clone()).map_err(|e| format!("harness: {e}"))
    }

    /// The app's setup, the parts a launcher without a window runs.
    async fn setup(name: &str, engine: &Path, fp: &Path) -> Result<Value, String> {
        let kind = live_engine_kind();
        let mut st = crate::settings_get()?;
        st.browser_engine = Some(kind);
        st.browser_path = if kind == crate::engine::BrowserEngine::ShardX {
            Some(engine.display().to_string())
        } else {
            None
        };
        crate::settings_save(st)?;
        let text = if fp.is_file() {
            std::fs::read_to_string(fp).map_err(|e| format!("{}: {e}", fp.display()))?
        } else {
            default_fingerprint_json()
        };
        crate::fingerprints::import(&text, Some(FP_ID.into())).map_err(|e| e.to_string())?;
        crate::team::set_device_name(name).map_err(|e| e.to_string())?;
        crate::space::live::set_tell(Arc::new(|event: &str, payload| record(event, payload)));
        crate::space::extensions::at_launch();
        crate::space::open::sweep();
        crate::space::live::follow_joined();
        crate::space::sync::start();
        Ok(json!({ "pid": std::process::id(), "device_id": crate::team::device_id(), "name": name }))
    }

    /// Until the profile's browser is gone and its close has run to the end.
    async fn closed(id: &str, within: Duration) -> Result<u64, String> {
        let t0 = Instant::now();
        loop {
            let open = crate::space::open::listed().iter().any(|l| l.profile_id == id);
            if !open && !crate::process::Tracker::shared().is_running(id) {
                return Ok(t0.elapsed().as_millis() as u64);
            }
            if t0.elapsed() > within {
                return Err(format!("harness: {id} still open after {within:?}"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn sync_settled(within: Duration) -> Value {
        let t0 = Instant::now();
        loop {
            let st = crate::sync_state().await;
            if st.status.state != "syncing" || t0.elapsed() > within {
                return val(st);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// A profile's settings with `config` and `meta` merged in, saved as the editor saves.
    async fn edit(id: &str, config: &Value, meta: &Value) -> Result<Value, String> {
        let mut p = crate::profile_get(id.to_string()).await?;
        if let Some(c) = config.as_object() {
            for (k, v) in c {
                p[k] = v.clone();
            }
        }
        if let Some(m) = meta.as_object() {
            for (k, v) in m {
                p["_meta"][k] = v.clone();
            }
        }
        let t = crate::ticket(epoch())?;
        crate::save_profile_core(None, p, true, crate::space::Door("profile_save"), &t)
            .await
            .map(val)
            .map_err(|e| e.to_string())
    }

    async fn handle(cmd: &str, a: Value) -> Result<Value, String> {
        match cmd {
            "state" => {
                let space = crate::team::state().map_err(|e| e.to_string())?;
                let teams = crate::team::followed();
                Ok(json!({
                    "space": val(&space),
                    "followed": teams,
                    "device_id": crate::team::device_id(),
                    "sync": val(crate::sync_state().await),
                }))
            }
            // ---- spaces ----
            "join" => {
                let (server, token) = split_invite(&s(&a, "invite")).ok_or("harness: not an invite")?;
                crate::space::join(&server, &token).await.map(val).map_err(|e| e.to_string())
            }
            "switch" => {
                let to = match s(&a, "team").as_str() {
                    "" => crate::team::Space::Personal,
                    t => crate::team::Space::Team { team_id: t.to_string() },
                };
                crate::space::switch(to).await.map(val).map_err(|e| e.to_string())
            }
            // ---- the admin's Team page ----
            "admin_folder_create" => {
                crate::team_admin_folder_create(team()?, s(&a, "name"), None).await.map(val)
            }
            "admin_member_create" => {
                let m = crate::team_admin_member_create(team()?, s(&a, "name")).await?;
                Ok(json!({ "member": val(&m.member), "invite": m.invite }))
            }
            "admin_set_grants" => {
                crate::team_admin_set_grants(team()?, s(&a, "member"), from(&a["grants"])?).await.map(val)
            }
            "admin_member_delete" => crate::team_admin_member_delete(team()?, s(&a, "member")).await.map(val),
            "admin_overview" => crate::team_admin_overview(team()?).await.map(val),
            // ---- the team's trash, as the Team page reads it ----
            "trash_list" => crate::team_trash_list(team()?).await.map(val),
            "trash_restore" => crate::team_trash_restore(team()?, s(&a, "id"), s(&a, "kind")).await.map(val),
            "my_access" => crate::team_my_access(team()?).await.map(val),
            // ---- profiles ----
            "profiles" => crate::profile_list().await.map(val),
            "profile_get" => crate::profile_get(s(&a, "id")).await,
            "create_profile" => {
                let mut m = crate::library_profile(FP_ID, None)?;
                m.insert("name".into(), Value::String(s(&a, "name")));
                if let Some(meta) = m.get_mut("_meta").and_then(Value::as_object_mut) {
                    meta.insert("folder".into(), Value::String(s(&a, "folder")));
                }
                let t = crate::ticket(epoch())?;
                crate::save_profile_core(None, Value::Object(m), true, crate::space::Door("profile_save"), &t)
                    .await
                    .map(val)
                    .map_err(|e| e.to_string())
            }
            "edit_profile" => edit(&s(&a, "id"), &a["config"], &a["meta"]).await,
            // ---- starting and stopping, as the local API starts with CDP ----
            "launch" => {
                let id = s(&a, "id");
                let t0 = Instant::now();
                let o = crate::launch::launch_profile(&id, true, false).await.map_err(|e| e.to_string())?;
                Ok(json!({
                    "pid": o.pid,
                    "ws": o.cdp.map(|c| c.web_socket_debugger_url),
                    "cdp_error": o.cdp_error,
                    "ms": t0.elapsed().as_millis() as u64,
                }))
            }
            // As the automation studio starts: the launcher's bus goes along, and CDP.
            "launch_bus" => {
                let id = s(&a, "id");
                let b = crate::bus().await?;
                let o = crate::launch::launch_profile_synced(&id, true, false, None, b.port, &b.token)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "pid": o.pid, "ws": o.cdp.map(|c| c.web_socket_debugger_url), "cdp_error": o.cdp_error }))
            }
            // Whether the profile's browser greeted the bus offering `{"quit":true}`.
            "bus_quits" => Ok(json!(crate::bus_now().is_some_and(|b| b.quits(&s(&a, "id"))))),
            "stop" => {
                let id = s(&a, "id");
                let since = ms();
                let killed = crate::process_kill(id.clone()).await?;
                let took = closed(&id, Duration::from_secs(a["secs"].as_u64().unwrap_or(120))).await?;
                Ok(json!({ "killed": killed, "closed_ms": took, "events": events_since(since) }))
            }
            // ---- failure modes ----
            "launch_twice" => {
                let id = s(&a, "id");
                let gap = a["gap_ms"].as_u64().unwrap_or(0);
                let t0 = Instant::now();
                let show = |r: anyhow::Result<crate::launch::LaunchOutcome>, d: Duration| match r {
                    Ok(o) => json!({ "ok": true, "pid": o.pid, "ws": o.cdp.map(|c| c.web_socket_debugger_url), "ms": d.as_millis() as u64 }),
                    Err(e) => json!({ "ok": false, "error": e.to_string(), "ms": d.as_millis() as u64 }),
                };
                let one = async { (crate::launch::launch_profile(&id, true, false).await, t0.elapsed()) };
                let two = async {
                    tokio::time::sleep(Duration::from_millis(gap)).await;
                    (crate::launch::launch_profile(&id, true, false).await, t0.elapsed())
                };
                let ((r1, d1), (r2, d2)) = tokio::join!(one, two);
                Ok(json!({ "first": show(r1, d1), "second": show(r2, d2) }))
            }
            "profile_delete" => crate::profile_delete(s(&a, "id"), epoch()).await.map(|_| Value::Null),
            "admin_member_reissue" => {
                let m = crate::team_admin_member_reissue(team()?, s(&a, "member")).await?;
                Ok(json!({ "member": val(&m.member), "invite": m.invite }))
            }
            "open_list" => Ok(val(crate::space::open::listed())),
            "wall" => Ok(json!(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))),
            "wait_closed" => {
                let since = a["since"].as_u64().unwrap_or(0);
                let took = closed(&s(&a, "id"), Duration::from_secs(a["secs"].as_u64().unwrap_or(60))).await?;
                Ok(json!({ "closed_ms": took, "events": events_since(since) }))
            }
            "running" => Ok(val(crate::process_list())),
            "sessions" => Ok(val(crate::team_sessions())),
            "events" => Ok(events_since(a["since"].as_u64().unwrap_or(0))),
            "now" => Ok(json!(ms())),
            // ---- the rest of a space ----
            "bookmark_save" => crate::bookmark_save(from(&a["entry"])?, epoch()).await.map(val),
            "bookmark_list" => crate::bookmark_list().await.map(val),
            "extension_import" => {
                let r = crate::extension_import(vec![s(&a, "path")], epoch(), None).await?;
                // One file: refused, its reason is the answer, as before several files were taken.
                match r.refused.into_iter().next() {
                    Some(no) if r.added.is_empty() => Err(no.error),
                    _ => Ok(val(r.added)),
                }
            }
            "extension_list" => crate::extension_list().await.map(val),
            "proxy_save" => crate::proxy_save(from(&a["entry"])?, epoch()).await.map(val),
            "proxy_list" => crate::proxy_list().await.map(val),
            "bind_proxy" => crate::profile_bind_proxy(s(&a, "id"), Some(s(&a, "proxy")), epoch()).await.map(val),
            "folder_add" => crate::folder_add(s(&a, "name"), epoch()).await.map(val),
            "set_folder" => crate::profile_set_folder(s(&a, "id"), s(&a, "folder"), epoch()).await.map(val),
            "folder_list" => crate::folder_list().await.map(val),
            "tag_save" => crate::tag_save(from(&a["tag"])?, None, epoch()).await.map(val),
            "tag_assign" => crate::tag_assign(from(&a["by_profile"])?, epoch()).await.map(val),
            "tag_list" => crate::tag_list().await.map(val),
            "automation_create" => crate::automation_create(s(&a, "name"), epoch()).await.map(val),
            "automation_save" => crate::automation_save(from(&a["project"])?, epoch()).await.map(val),
            "automation_list" => crate::automation_list().await.map(val),
            // ---- personal sync ----
            "sync_connect" => {
                let (server, token) = match split_invite(&s(&a, "invite")) {
                    Some((s, t)) => (Some(s), Some(t)),
                    None => (None, None),
                };
                let team = Some(s(&a, "team")).filter(|t| !t.is_empty());
                crate::sync_connect(server, token, team).await.map(val)
            }
            "sync_state" => Ok(val(crate::sync_state().await)),
            "sync_now" => {
                crate::sync_now().await?;
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(sync_settled(Duration::from_secs(120)).await)
            }
            "sync_settled" => Ok(sync_settled(Duration::from_secs(120)).await),
            "sync_invite" => crate::sync_invite().await.map(|i| json!(i.invite)),
            "sync_disconnect" => crate::sync_disconnect(a["remove"].as_bool().unwrap_or(false)).await.map(val),
            "sync_set" => {
                let ids: Vec<String> = from(&a["ids"])?;
                crate::profile_sync_set(ids, a["on"].as_bool().unwrap_or(true)).await.map(val)
            }
            "set_engine" => {
                let mut st = crate::settings_get()?;
                st.browser_engine = from(&a["engine"])?;
                st.chrome_path = from(&a["chrome_path"])?;
                crate::settings_save(st)?;
                Ok(Value::Null)
            }
            other => Err(format!("harness: no command {other}")),
        }
    }

    fn events_since(since: u64) -> Value {
        let all = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
        Value::Array(all.iter().filter(|e| e["t"].as_u64().unwrap_or(0) >= since).cloned().collect())
    }

    pub(super) fn main(name: String, root: PathBuf, engine: PathBuf, fp: PathBuf) {
        let config = root.join("config");
        std::fs::create_dir_all(&config).expect("the device's config dir");
        // Every thread of this launcher, the runtime's and its blocking pool's,
        // reads this device's settings, and starts reapers as the app does.
        let on_start = {
            let config = config.clone();
            move || {
                crate::store::set_test_config(Some(config.clone()));
                crate::space::reap::tests::spawn_reapers(true);
            }
        };
        on_start();
        crate::store::set_data_root(Some(root.join("data")));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(4)
            .on_thread_start(on_start)
            .build()
            .expect("a runtime");
        rt.block_on(async move {
            T0.get_or_init(Instant::now);
            match setup(&name, &engine, &fp).await {
                Ok(v) => say(json!({ "ready": v })),
                Err(e) => {
                    say(json!({ "ready": null, "error": e }));
                    std::process::exit(3);
                }
            }
            // Commands come one line each; each answers on its own, by id.
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
            while let Some(line) = rx.recv().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                let id = msg["id"].clone();
                let cmd = msg["cmd"].as_str().unwrap_or_default().to_string();
                if cmd == "exit" {
                    // As the app quits: what is open here is closed and sent back first.
                    crate::space::open::close_all(crate::space::open::QUIT_WAIT).await;
                    say(json!({ "id": id, "ok": true, "value": null }));
                    std::process::exit(0);
                }
                let args = msg["args"].clone();
                tokio::spawn(async move {
                    let r = handle(&cmd, args).await;
                    say(match r {
                        Ok(v) => json!({ "id": id, "ok": true, "value": v }),
                        Err(e) => json!({ "id": id, "ok": false, "error": e }),
                    });
                });
            }
            // The harness went away: quit as the app would.
            crate::space::open::close_all(crate::space::open::QUIT_WAIT).await;
            std::process::exit(0);
        });
    }
}

/// One launcher of the live run; does nothing unless started by [`run`].
#[test]
#[ignore = "started by live_e2e::run"]
fn device() {
    let Ok(name) = std::env::var(ENV_NAME) else { return };
    let root = PathBuf::from(std::env::var(ENV_ROOT).expect("SHARDX_LIVE_ROOT"));
    let engine = PathBuf::from(std::env::var(ENV_ENGINE).expect("SHARDX_ENGINE"));
    let fp = PathBuf::from(std::env::var(ENV_FP).expect("SHARDX_LIVE_FINGERPRINT"));
    device::main(name, root, engine, fp);
}

// =====================================================================
// The harness: server, devices, site, proxy, CDP, the scenarios, the report.
// =====================================================================

mod harness {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::process::{Child, ChildStdin, Command};

    pub type R<T = ()> = Result<T, String>;

    fn e2s<E: std::fmt::Display>(e: E) -> String {
        format!("harness: {e}")
    }

    pub fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    pub fn udd_dir_for(data_root: &Path, kind: crate::engine::BrowserEngine, id: &str) -> PathBuf {
        let dir = match kind {
            crate::engine::BrowserEngine::ShardX => "user-data",
            crate::engine::BrowserEngine::Chromix => "user-data-chromix",
            crate::engine::BrowserEngine::Chrome => "user-data-chrome",
        };
        data_root.join(dir).join(id)
    }

    #[cfg(unix)]
    fn to_pid_t(pid: u32) -> Option<libc::pid_t> {
        libc::pid_t::try_from(pid).ok().filter(|&p| p > 0)
    }

    pub fn kill_pid_term(pid: u32) {
        if pid == 0 {
            return;
        }
        #[cfg(unix)]
        if let Some(p) = to_pid_t(pid) {
            // SAFETY: `p` is a positive `pid_t` validated above.
            unsafe {
                libc::kill(p, libc::SIGTERM);
            }
        }
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T"])
                .output();
        }
    }

    pub fn kill_pid_hard(pid: u32) {
        if pid == 0 {
            return;
        }
        #[cfg(unix)]
        if let Some(p) = to_pid_t(pid) {
            // SAFETY: `p` is a positive `pid_t` validated above.
            unsafe {
                libc::kill(p, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        // SAFETY: `OpenProcess`/`TerminateProcess`/`CloseHandle` use a valid PID and close the handle on all paths.
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    pub fn pid_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        #[cfg(unix)]
        {
            let Some(p) = to_pid_t(pid) else {
                return false;
            };
            // SAFETY: signal 0 checks process existence for positive `p` without sending a signal.
            unsafe { libc::kill(p, 0) == 0 }
        }
        #[cfg(windows)]
        // SAFETY: `OpenProcess`/`WaitForSingleObject`/`CloseHandle` use a valid handle and close it before returning.
        unsafe {
            use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
            use windows_sys::Win32::System::Threading::{
                OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
            };
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return false;
            }
            let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            CloseHandle(h);
            alive
        }
    }

    pub fn process_cmdline(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        #[cfg(unix)]
        {
            std::process::Command::new("ps")
                .args(["-o", "command=", "-p", &pid.to_string()])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default()
        }
        #[cfg(windows)]
        {
            std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine"),
                ])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default()
        }
    }

    pub fn processes_matching(substr: &str) -> Vec<(u32, String)> {
        #[cfg(unix)]
        {
            let ps = std::process::Command::new("ps")
                .args(["-axo", "pid=,command="])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();
            ps.lines()
                .filter(|l| l.contains(substr))
                .filter_map(|l| {
                    let l = l.trim();
                    let (p, c) = l.split_once(' ')?;
                    Some((p.trim().parse().ok()?, c.trim().to_string()))
                })
                .collect()
        }
        #[cfg(windows)]
        {
            let escaped = substr.replace('\'', "''");
            let ps = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -and $_.CommandLine.Contains('{escaped}') }} | ForEach-Object {{ \"$($_.ProcessId)`t$($_.CommandLine)\" }}"
                    ),
                ])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();
            ps.lines()
                .filter_map(|l| {
                    let (p, c) = l.trim().split_once('\t')?;
                    Some((p.trim().parse().ok()?, c.trim().to_string()))
                })
                .collect()
        }
    }

    pub fn browsers_on(udd: &Path) -> Vec<u32> {
        let mark = format!("--user-data-dir={}", udd.display());
        processes_matching(&mark)
            .into_iter()
            .filter(|(_, cmd)| !cmd.contains("--type=") && !cmd.contains("--reap"))
            .map(|(pid, _)| pid)
            .collect()
    }

    pub fn reaper_active() -> bool {
        !processes_matching("--reap").is_empty()
    }

    pub fn reaper_lines(needle: &str) -> Vec<String> {
        processes_matching("--reap")
            .into_iter()
            .filter(|(_, cmd)| cmd.contains(needle))
            .map(|(pid, cmd)| format!("{pid} {cmd}"))
            .collect()
    }

    fn append(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new().create(true).append(true).open(path).expect("a log file")
    }

    // ---- the team server, its own binary ----

    pub struct Server {
        pub bin: PathBuf,
        pub data: PathBuf,
        pub port: u16,
        pub log: PathBuf,
        pub child: Option<Child>,
        /// Extra environment, e.g. the wall-clock shim.
        pub env: Vec<(String, String)>,
    }

    impl Server {
        pub fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        /// Started on its data dir; the admin invite on a first run.
        pub async fn start(&mut self) -> R<Option<String>> {
            let first = !self.data.join("team.sqlite").exists();
            let log = append(&self.log);
            let mut cmd = Command::new(&self.bin);
            cmd.env("SHARDBROWSER_TEAM_DATA_DIR", &self.data)
                .env("SHARDBROWSER_TEAM_BIND", format!("127.0.0.1:{}", self.port))
                .env("SHARDBROWSER_TEAM_NAME", "Live E2E")
                .env("RUST_LOG", "info")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::from(log))
                .kill_on_drop(true);
            for (k, v) in &self.env {
                cmd.env(k, v);
            }
            let mut child = cmd.spawn().map_err(e2s)?;
            let out = child.stdout.take().unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let mut log = append(&self.log);
            tokio::spawn(async move {
                use std::io::Write;
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    let _ = writeln!(log, "{l}");
                    let _ = tx.send(l);
                }
            });
            self.child = Some(child);
            let mut invite = None;
            let health = reqwest::Client::builder().no_proxy().build().map_err(e2s)?;
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                while let Ok(l) = rx.try_recv() {
                    if let Some(i) = l.trim().strip_prefix("invite:") {
                        invite = Some(i.trim().to_string());
                    }
                }
                let healthy = health.get(format!("{}/health", self.url())).send().await.is_ok_and(|r| r.status().is_success());
                if healthy && (!first || invite.is_some()) {
                    // Lines that come after the health check are still logged.
                    tokio::spawn(async move { while rx.recv().await.is_some() {} });
                    return Ok(invite);
                }
                if Instant::now() > until {
                    return Err("harness: the team server did not come up".into());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }

        /// SIGTERM (or kill on Windows), as `docker stop` asks; killed if it does not go.
        pub async fn stop(&mut self) {
            if let Some(mut c) = self.child.take() {
                if let Some(pid) = c.id() {
                    kill_pid_term(pid);
                }
                if tokio::time::timeout(Duration::from_secs(15), c.wait()).await.is_err() {
                    let _ = c.kill().await;
                }
            }
        }
    }

    // ---- a device ----

    pub struct Dev {
        pub name: &'static str,
        pub role: &'static str,
        pub root: PathBuf,
        pub pid: u32,
        pub device_id: String,
        child: Child,
        stdin: ChildStdin,
        rx: tokio::sync::mpsc::UnboundedReceiver<Value>,
        next: u64,
    }

    pub struct Spawn<'a> {
        pub engine: &'a Path,
        pub fp: &'a Path,
        pub logs: &'a Path,
    }

    impl Dev {
        pub async fn spawn(name: &'static str, role: &'static str, root: PathBuf, how: &Spawn<'_>) -> R<Dev> {
            Self::spawn_env(name, role, root, how, &[]).await
        }

        pub async fn spawn_env(
            name: &'static str,
            role: &'static str,
            root: PathBuf,
            how: &Spawn<'_>,
            extra: &[(String, String)],
        ) -> R<Dev> {
            std::fs::create_dir_all(&root).map_err(e2s)?;
            let log_path = how.logs.join(format!("{role}.log"));
            let mut cmd = Command::new(std::env::current_exe().map_err(e2s)?);
            cmd.args(["--exact", "live_e2e::device", "--ignored", "--nocapture", "--test-threads=1", "-q"])
                .env(ENV_NAME, name)
                .env(ENV_ROLE, role)
                .env(ENV_ROOT, &root)
                .env(ENV_ENGINE, how.engine)
                .env(ENV_FP, how.fp)
                .env("RUST_BACKTRACE", "1")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::from(append(&log_path)))
                .kill_on_drop(true);
            for (k, v) in extra {
                cmd.env(k, v);
            }
            let mut child = cmd.spawn().map_err(e2s)?;
            let pid = child.id().unwrap_or(0);
            let out = child.stdout.take().unwrap();
            let stdin = child.stdin.take().unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
            let mut log = append(&log_path);
            tokio::spawn(async move {
                use std::io::Write;
                let mut lines = BufReader::new(out).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    if let Some(j) = l.strip_prefix(MARK) {
                        if let Ok(v) = serde_json::from_str::<Value>(j) {
                            let _ = tx.send(v);
                            continue;
                        }
                    }
                    let _ = writeln!(log, "{l}");
                }
            });
            let ready = match tokio::time::timeout(Duration::from_secs(300), rx.recv()).await {
                Ok(Some(v)) => v,
                _ => return Err(format!("harness: {name} did not start (see logs/{role}.log)")),
            };
            if ready["ready"].is_null() {
                return Err(format!("harness: {name} did not start: {}", ready["error"]));
            }
            let device_id = ready["ready"]["device_id"].as_str().unwrap_or_default().to_string();
            Ok(Dev { name, role, root, pid, device_id, child, stdin, rx, next: 0 })
        }

        pub async fn call(&mut self, cmd: &str, args: Value) -> R<Value> {
            self.next += 1;
            let id = self.next;
            let line = format!("{}\n", json!({ "id": id, "cmd": cmd, "args": args }));
            self.stdin.write_all(line.as_bytes()).await.map_err(e2s)?;
            loop {
                match tokio::time::timeout(Duration::from_secs(900), self.rx.recv()).await {
                    Err(_) => return Err(format!("harness: {} {cmd}: no answer in 900 s", self.name)),
                    Ok(None) => return Err(format!("harness: {} is gone", self.name)),
                    Ok(Some(v)) if v["id"] == json!(id) => {
                        return if v["ok"] == json!(true) {
                            Ok(v["value"].clone())
                        } else {
                            Err(v["error"].as_str().unwrap_or("?").to_string())
                        };
                    }
                    Ok(Some(_)) => continue,
                }
            }
        }

        /// Quit as the app quits: what is open is closed and sent back first.
        pub async fn exit(mut self) {
            let _ = tokio::time::timeout(Duration::from_secs(150), self.call("exit", json!({}))).await;
            let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
            let _ = self.child.kill().await;
        }

        /// kill -9: the launcher dies with whatever it has open.
        pub async fn kill9(mut self) {
            kill_pid_hard(self.pid);
            let _ = self.child.wait().await;
        }

        pub fn data(&self) -> PathBuf {
            self.root.join("data")
        }

        pub fn log(&self, logs: &Path) -> String {
            std::fs::read_to_string(logs.join(format!("{}.log", self.role))).unwrap_or_default()
        }
    }

    // ---- the test site ----

    pub struct Site {
        pub port: u16,
        pub hits: Arc<Mutex<Vec<String>>>,
    }

    const PAGE: &str = "<!doctype html><html><head><title>live</title></head><body><h1>live site</h1></body></html>";

    pub async fn site() -> Site {
        use axum::extract::{Query, State};
        use axum::http::{header, HeaderMap};
        use axum::response::{Html, IntoResponse};
        use axum::routing::get;
        type Hits = Arc<Mutex<Vec<String>>>;
        fn hit(hits: &Hits, h: &HeaderMap, what: String) {
            let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("?");
            hits.lock().unwrap().push(format!("{host} {what}"));
        }
        async fn page(State(hits): State<Hits>, h: HeaderMap) -> Html<&'static str> {
            hit(&hits, &h, "GET /".into());
            Html(PAGE)
        }
        // A cookie from the server (HttpOnly), one from the page, and a localStorage key.
        async fn set(State(hits): State<Hits>, h: HeaderMap, Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
            let k = q.get("k").cloned().unwrap_or_default();
            let v = q.get("v").cloned().unwrap_or_default();
            hit(&hits, &h, format!("GET /set k={k} v={v}"));
            let body = format!(
                "<!doctype html><html><head><title>set</title></head><body><script>\
                 localStorage.setItem('ls_{k}','{v}');\
                 document.cookie='js_{k}={v}; max-age=31536000; path=/';\
                 document.title='set-done';</script></body></html>"
            );
            let cookie = format!("srv_{k}={v}; Max-Age=31536000; Path=/; HttpOnly");
            ([(header::SET_COOKIE, cookie)], Html(body))
        }
        let hits: Hits = Arc::new(Mutex::new(Vec::new()));
        let app = axum::Router::new().route("/", get(page)).route("/set", get(set)).with_state(hits.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(l, app).await;
        });
        Site { port, hits }
    }

    // ---- an HTTP proxy, for a profile's bound proxy: `*.test` is the test site ----

    pub struct Proxy {
        pub port: u16,
        pub log: Arc<Mutex<Vec<String>>>,
    }

    pub async fn proxy(site_port: u16) -> Proxy {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = l.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let _ = relay(conn, site_port, seen, None).await;
                });
            }
        });
        Proxy { port, log }
    }

    pub async fn http_auth_proxy(site_port: u16, expected_basic_b64: String) -> Proxy {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = l.accept().await {
                let seen = seen.clone();
                let auth = expected_basic_b64.clone();
                tokio::spawn(async move {
                    let _ = relay(conn, site_port, seen, Some(auth)).await;
                });
            }
        });
        Proxy { port, log }
    }

    /// One request per connection: CONNECT is tunnelled, plain HTTP rewritten to origin form.
    async fn relay(
        mut conn: tokio::net::TcpStream,
        site_port: u16,
        seen: Arc<Mutex<Vec<String>>>,
        expected_auth: Option<String>,
    ) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        let head_end = loop {
            let n = conn.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p + 4;
            }
            if buf.len() > 65536 {
                return Ok(());
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let rest = buf[head_end..].to_vec();
        let mut lines = head.split("\r\n");
        let first = lines.next().unwrap_or_default();
        let mut parts = first.split_whitespace();
        let (method, target, version) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or("HTTP/1.1"));
        let rest_lines: Vec<&str> = lines.filter(|l| !l.is_empty()).collect();
        if let Some(want) = &expected_auth {
            let got = rest_lines.iter().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case("proxy-authorization").then(|| v.trim())
            });
            let expected_hdr = format!("Basic {want}");
            if got != Some(expected_hdr.as_str()) {
                seen.lock().unwrap().push(format!("407 {method} {target} got={got:?}"));
                conn.write_all(
                    b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"live\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ).await?;
                return Ok(());
            }
            seen.lock().unwrap().push(format!("AUTH-OK {method} {target}"));
        } else {
            seen.lock().unwrap().push(format!("{method} {target}"));
        }
        let map = |host: &str, port: u16| -> (String, u16) {
            if host.ends_with(".test") {
                ("127.0.0.1".into(), site_port)
            } else {
                (host.to_string(), port)
            }
        };
        if method.eq_ignore_ascii_case("CONNECT") {
            let (h, p) = target.rsplit_once(':').unwrap_or((target, "443"));
            let (h, p) = map(h, p.parse().unwrap_or(443));
            let mut up = tokio::net::TcpStream::connect((h.as_str(), p)).await?;
            conn.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
            up.write_all(&rest).await?;
            tokio::io::copy_bidirectional(&mut conn, &mut up).await?;
            return Ok(());
        }
        let Ok(url) = url::Url::parse(target) else { return Ok(()) };
        let (h, p) = map(url.host_str().unwrap_or(""), url.port_or_known_default().unwrap_or(80));
        let mut path = url.path().to_string();
        if let Some(q) = url.query() {
            path.push('?');
            path.push_str(q);
        }
        let mut out = format!("{method} {path} {version}\r\n");
        for l in rest_lines {
            let name = l.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
            if !matches!(name.as_str(), "proxy-connection" | "connection" | "keep-alive" | "proxy-authorization") {
                out.push_str(l);
                out.push_str("\r\n");
            }
        }
        out.push_str("Connection: close\r\n\r\n");
        let mut up = tokio::net::TcpStream::connect((h.as_str(), p)).await?;
        up.write_all(out.as_bytes()).await?;
        up.write_all(&rest).await?;
        tokio::io::copy_bidirectional(&mut conn, &mut up).await?;
        Ok(())
    }

    pub async fn socks5_auth_proxy(site_port: u16, expected_user: String, expected_pass: String) -> Proxy {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = l.accept().await {
                let seen = seen.clone();
                let u = expected_user.clone();
                let p = expected_pass.clone();
                tokio::spawn(async move {
                    let _ = socks5_relay(conn, site_port, seen, u, p).await;
                });
            }
        });
        Proxy { port, log }
    }

    async fn socks5_relay(
        mut conn: tokio::net::TcpStream,
        site_port: u16,
        seen: Arc<Mutex<Vec<String>>>,
        expected_user: String,
        expected_pass: String,
    ) -> std::io::Result<()> {
        let mut hdr = [0u8; 2];
        conn.read_exact(&mut hdr).await?;
        if hdr[0] != 5 {
            return Ok(());
        }
        let mut methods = vec![0u8; hdr[1] as usize];
        conn.read_exact(&mut methods).await?;
        if !methods.contains(&0x02) {
            conn.write_all(&[0x05, 0xff]).await?;
            return Ok(());
        }
        conn.write_all(&[0x05, 0x02]).await?;

        // RFC 1929 username/password subnegotiation.
        let mut av = [0u8; 2];
        conn.read_exact(&mut av).await?;
        if av[0] != 0x01 {
            conn.write_all(&[0x01, 0x01]).await?;
            return Ok(());
        }
        let mut ubuf = vec![0u8; av[1] as usize];
        conn.read_exact(&mut ubuf).await?;
        let mut plen = [0u8; 1];
        conn.read_exact(&mut plen).await?;
        let mut pbuf = vec![0u8; plen[0] as usize];
        conn.read_exact(&mut pbuf).await?;
        let u = String::from_utf8_lossy(&ubuf).to_string();
        let p = String::from_utf8_lossy(&pbuf).to_string();
        if u != expected_user || p != expected_pass {
            seen.lock().unwrap().push(format!("SOCKS5-BAD-AUTH user={u}"));
            conn.write_all(&[0x01, 0x01]).await?;
            return Ok(());
        }
        conn.write_all(&[0x01, 0x00]).await?;

        let mut req = [0u8; 4];
        conn.read_exact(&mut req).await?;
        if req[0] != 5 || req[1] != 1 {
            conn.write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(());
        }
        let host = match req[3] {
            0x01 => {
                let mut ip = [0u8; 4];
                conn.read_exact(&mut ip).await?;
                std::net::Ipv4Addr::from(ip).to_string()
            }
            0x03 => {
                let mut l = [0u8; 1];
                conn.read_exact(&mut l).await?;
                let mut d = vec![0u8; l[0] as usize];
                conn.read_exact(&mut d).await?;
                String::from_utf8_lossy(&d).to_string()
            }
            0x04 => {
                let mut ip = [0u8; 16];
                conn.read_exact(&mut ip).await?;
                std::net::Ipv6Addr::from(ip).to_string()
            }
            _ => return Ok(()),
        };
        let mut port_bytes = [0u8; 2];
        conn.read_exact(&mut port_bytes).await?;
        let dst_port = u16::from_be_bytes(port_bytes);
        seen.lock().unwrap().push(format!("SOCKS5-AUTH-OK user={u} {host}:{dst_port}"));

        let (up_host, up_port) = if host.ends_with(".test") {
            ("127.0.0.1".to_string(), site_port)
        } else {
            (host, dst_port)
        };
        let mut up = tokio::net::TcpStream::connect((up_host.as_str(), up_port)).await?;
        conn.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0]).await?;
        tokio::io::copy_bidirectional(&mut conn, &mut up).await?;
        Ok(())
    }

    pub async fn http_call(
        method: reqwest::Method,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> R<(u16, Value)> {
        let client = reqwest::Client::builder().no_proxy().build().map_err(e2s)?;
        let mut req = client.request(method, url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let resp = req.send().await.map_err(e2s)?;
        let st = resp.status().as_u16();
        let bytes = resp.bytes().await.map_err(e2s)?;
        let val = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
        Ok((st, val))
    }

    // ---- a link that can be cut: a TCP relay in front of the team server ----

    #[derive(Default)]
    pub struct RelaySt {
        down: std::sync::atomic::AtomicBool,
        /// One connection carrying this many bytes up trips the link; 0 never.
        cut_at: std::sync::atomic::AtomicU64,
        down_for_ms: std::sync::atomic::AtomicU64,
        /// Bytes per second upstream (device to server); 0 unlimited.
        rate: std::sync::atomic::AtomicU64,
        conns: Mutex<Vec<tokio::task::AbortHandle>>,
        pub log: Mutex<Vec<String>>,
        up_total: std::sync::atomic::AtomicU64,
    }

    pub struct Relay {
        pub port: u16,
        pub st: Arc<RelaySt>,
    }

    impl RelaySt {
        fn say(&self, s: String) {
            eprintln!("[relay] {s}");
            self.log.lock().unwrap().push(s);
        }

        /// The link goes down: every connection dropped, new ones refused.
        pub fn go_down(self: &Arc<Self>, for_: Option<Duration>) {
            use std::sync::atomic::Ordering::SeqCst;
            self.down.store(true, SeqCst);
            for h in self.conns.lock().unwrap().drain(..) {
                h.abort();
            }
            self.say(format!("down (for {for_:?})"));
            if let Some(d) = for_ {
                let me = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(d).await;
                    me.down.store(false, SeqCst);
                    me.say("up again".into());
                });
            }
        }
    }

    impl Relay {
        pub async fn start(target: u16) -> Relay {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            let st: Arc<RelaySt> = Arc::new(RelaySt::default());
            let st2 = st.clone();
            tokio::spawn(async move {
                use std::sync::atomic::Ordering::SeqCst;
                while let Ok((c, _)) = l.accept().await {
                    if st2.down.load(SeqCst) {
                        drop(c);
                        continue;
                    }
                    let st3 = st2.clone();
                    let h = tokio::spawn(async move {
                        let _ = Relay::pipe(c, target, st3).await;
                    });
                    st2.conns.lock().unwrap().push(h.abort_handle());
                }
            });
            Relay { port, st }
        }

        async fn pipe(c: tokio::net::TcpStream, target: u16, st: Arc<RelaySt>) -> std::io::Result<()> {
            use std::sync::atomic::Ordering::SeqCst;
            let u = tokio::net::TcpStream::connect(("127.0.0.1", target)).await?;
            let (mut cr, mut cw) = c.into_split();
            let (mut ur, mut uw) = u.into_split();
            let up_st = st.clone();
            let up = async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut sent = 0u64;
                let mut free_at = tokio::time::Instant::now();
                loop {
                    let n = cr.read(&mut buf).await?;
                    if n == 0 {
                        let _ = uw.shutdown().await;
                        return Ok::<(), std::io::Error>(());
                    }
                    let rate = up_st.rate.load(SeqCst);
                    if rate > 0 {
                        let now = tokio::time::Instant::now();
                        free_at = free_at.max(now) + Duration::from_secs_f64(n as f64 / rate as f64);
                        tokio::time::sleep_until(free_at).await;
                    }
                    uw.write_all(&buf[..n]).await?;
                    sent += n as u64;
                    up_st.up_total.fetch_add(n as u64, SeqCst);
                    let cut = up_st.cut_at.load(SeqCst);
                    if cut > 0 && sent >= cut {
                        up_st.cut_at.store(0, SeqCst);
                        up_st.say(format!("cut a connection after {sent} bytes up"));
                        let d = Duration::from_millis(up_st.down_for_ms.load(SeqCst));
                        up_st.go_down(Some(d));
                        return Ok(());
                    }
                }
            };
            let down = async move { tokio::io::copy(&mut ur, &mut cw).await.map(|_| ()) };
            let _ = tokio::join!(up, down);
            Ok(())
        }

        pub fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        /// The first connection to carry `bytes` up takes the link down for `for_`.
        pub fn cut_after(&self, bytes: u64, for_: Duration) {
            use std::sync::atomic::Ordering::SeqCst;
            self.st.down_for_ms.store(for_.as_millis() as u64, SeqCst);
            self.st.cut_at.store(bytes, SeqCst);
        }

        pub fn throttle(&self, bytes_per_sec: u64) {
            self.st.rate.store(bytes_per_sec, std::sync::atomic::Ordering::SeqCst);
            self.st.say(format!("upstream throttled to {bytes_per_sec} B/s"));
        }
    }

    // ---- CDP ----

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    pub struct Cdp {
        ws: Ws,
        id: u64,
        pub wait: Duration,
    }

    impl Cdp {
        pub async fn connect(url: &str) -> R<Cdp> {
            let (ws, _) = tokio_tungstenite::connect_async(url).await.map_err(e2s)?;
            Ok(Cdp { ws, id: 0, wait: Duration::from_secs(30) })
        }

        pub async fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> R<Value> {
            use tokio_tungstenite::tungstenite::Message;
            self.id += 1;
            let id = self.id;
            let mut msg = json!({ "id": id, "method": method, "params": params });
            if let Some(s) = session {
                msg["sessionId"] = json!(s);
            }
            self.ws.send(Message::Text(msg.to_string())).await.map_err(e2s)?;
            let until = Instant::now() + self.wait;
            loop {
                let left = until.saturating_duration_since(Instant::now());
                let m = tokio::time::timeout(left, self.ws.next())
                    .await
                    .map_err(|_| format!("harness: CDP {method}: no answer"))?;
                let Some(m) = m else { return Err("harness: CDP closed".into()) };
                if let Message::Text(t) = m.map_err(e2s)? {
                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                    if v["id"] == json!(id) {
                        if let Some(e) = v.get("error") {
                            return Err(format!("CDP {method}: {e}"));
                        }
                        return Ok(v["result"].clone());
                    }
                }
            }
        }

        /// A new tab on `url`, attached, once it has loaded.
        pub async fn open(&mut self, url: &str) -> R<String> {
            let t = self.call("Target.createTarget", json!({ "url": url }), None).await?;
            let tid = t["targetId"].as_str().unwrap_or_default().to_string();
            let a = self.call("Target.attachToTarget", json!({ "targetId": tid, "flatten": true }), None).await?;
            let sid = a["sessionId"].as_str().unwrap_or_default().to_string();
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                let r = self.eval(&sid, "document.readyState + '|' + location.href", false).await.unwrap_or_default();
                let r = r.as_str().unwrap_or_default();
                if r.starts_with("complete|") && r["complete|".len()..].starts_with(url.split('?').next().unwrap_or(url)) {
                    return Ok(sid);
                }
                if Instant::now() > until {
                    return Err(format!("harness: {url} did not load (last: {r})"));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }

        pub async fn eval(&mut self, sid: &str, expr: &str, promise: bool) -> R<Value> {
            let r = self
                .call("Runtime.evaluate", json!({ "expression": expr, "returnByValue": true, "awaitPromise": promise }), Some(sid))
                .await?;
            if let Some(ex) = r.get("exceptionDetails") {
                return Err(format!("CDP evaluate: {ex}"));
            }
            Ok(r["result"]["value"].clone())
        }

        pub async fn cookies(&mut self) -> R<Vec<Value>> {
            let r = self.call("Storage.getCookies", json!({}), None).await?;
            Ok(r["cookies"].as_array().cloned().unwrap_or_default())
        }

        pub async fn targets(&mut self) -> R<Vec<Value>> {
            let r = self.call("Target.getTargets", json!({}), None).await?;
            Ok(r["targetInfos"].as_array().cloned().unwrap_or_default())
        }
    }

    /// name=value of the cookies on `host`, sorted.
    pub fn cookie_pairs(all: &[Value], host: &str) -> Vec<String> {
        let mut v: Vec<String> = all
            .iter()
            .filter(|c| c["domain"].as_str().is_some_and(|d| d.trim_start_matches('.') == host))
            .map(|c| format!("{}={}", c["name"].as_str().unwrap_or(""), c["value"].as_str().unwrap_or("")))
            .collect();
        v.sort();
        v
    }

    // ---- the report ----

    #[derive(Default, serde::Serialize)]
    pub struct Row {
        pub id: String,
        pub scenario: String,
        pub pass: bool,
        pub checks: Vec<String>,
        pub evidence: Vec<String>,
    }

    #[derive(Default)]
    pub struct Report {
        pub rows: Vec<Row>,
        pub out: PathBuf,
    }

    impl Report {
        pub fn begin(&mut self, id: &str, scenario: &str) {
            eprintln!("\n[live] ==== {id}: {scenario}");
            self.rows.push(Row { id: id.into(), scenario: scenario.into(), pass: true, ..Default::default() });
        }

        fn row(&mut self) -> &mut Row {
            self.rows.last_mut().expect("a scenario begun")
        }

        pub fn note(&mut self, s: impl Into<String>) {
            let s = s.into();
            eprintln!("[live]   . {s}");
            self.row().evidence.push(s);
        }

        pub fn check(&mut self, ok: bool, what: impl Into<String>) -> bool {
            let what = what.into();
            eprintln!("[live]   {} {what}", if ok { "PASS" } else { "FAIL" });
            let r = self.row();
            r.checks.push(format!("{} {what}", if ok { "PASS" } else { "FAIL" }));
            if !ok {
                r.pass = false;
            }
            ok
        }

        pub fn save(&self) {
            let _ = std::fs::write(self.out.join("evidence.json"), serde_json::to_vec_pretty(&self.rows).unwrap());
            let mut md = String::from("| # | scenario | result | checks | evidence |\n|---|---|---|---|---|\n");
            let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
            for r in &self.rows {
                md.push_str(&format!(
                    "| {} | {} | {} | {} | {} |\n",
                    r.id,
                    cell(&r.scenario),
                    if r.pass { "PASS" } else { "FAIL" },
                    cell(&r.checks.join("<br>")),
                    cell(&r.evidence.join("<br>")),
                ));
            }
            let _ = std::fs::write(self.out.join("evidence.md"), md);
        }
    }
}

// =====================================================================
// The scenarios.
// =====================================================================

use harness::{cookie_pairs, Cdp, Dev, Report, Server, R};

struct World {
    out: PathBuf,
    logs: PathBuf,
    engine: PathBuf,
    engine_kind: crate::engine::BrowserEngine,
    fp: PathBuf,
    server: Server,
    site: harness::Site,
    proxy: harness::Proxy,
    admin: Dev,
    a: Option<Dev>,
    b: Dev,
    report: Report,
    /// The team's key, as the admin's vouch learned it: raw requests are held to it.
    key: String,
    admin_token: String,
    team: String,
    member_a: String,
    member_b: String,
    token_a: String,
    /// The team profile in Shop, and the one in Other.
    p: String,
    q: String,
    a_browser: u32,
    /// The personal synced profile.
    sp: String,
    // ---- the failure-mode run ----
    relay: Option<harness::Relay>,
    c: Option<Dev>,
    d: Option<Dev>,
    e: Option<Dev>,
    member_c: String,
    member_d: String,
    token_c: String,
    invite_c: String,
    /// The big profile.
    p2: String,
    /// The wall-clock shim, and the files that set each skewed clock.
    skew_lib: Option<PathBuf>,
    server_skew: PathBuf,
    d_skew: PathBuf,
}

fn grant(scope: Value, actions: &[&str]) -> Vec<Value> {
    actions.iter().map(|a| json!({ "scope": scope.clone(), "action": a, "allow": true })).collect()
}

fn team_scope() -> Value {
    json!({ "kind": "team" })
}

fn folder_scope(name: &str) -> Value {
    json!({ "kind": "folder", "name": name })
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 600 {
        format!("{}…", s.chars().take(600).collect::<String>())
    } else {
        s
    }
}

impl World {
    fn a(&mut self) -> &mut Dev {
        self.a.as_mut().expect("device A is up")
    }

    fn site_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.site.port)
    }

    /// The site by a name only the bound proxy resolves.
    fn proxied_url(&self, path: &str) -> String {
        format!("http://live.test:{}{path}", self.site.port)
    }

    /// A client for any token, held to the team's key: the harness speaks as the server's other callers.
    fn raw_client(&self, token: &str, device: &str) -> crate::space::client::TeamClient {
        crate::space::client::TeamClient::held_to(&self.server.url(), token, device, &self.key)
    }

    async fn server_get(&self, token: &str, path: &str) -> R<Value> {
        let c = self.raw_client(token, "live-harness");
        let (status, body) = c.raw(crate::space::client::Method::GET, path, None).await.map_err(|e| format!("harness: {e}"))?;
        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(format!("{path}: {status} {v}"));
        }
        Ok(v)
    }

    /// The team profile's row as the server keeps it.
    async fn row(&self, id: &str) -> R<Value> {
        self.server_get(&self.admin_token, &format!("/profiles/{id}")).await
    }

    fn copy_dir(&self, dev: &Dev, id: &str) -> PathBuf {
        dev.data().join("team-open").join(&self.team).join(id)
    }

    async fn rights_of(dev: &mut Dev, id: &str) -> R<Value> {
        let rows = dev.call("profiles", json!({})).await?;
        Ok(rows.as_array().and_then(|r| r.iter().find(|p| p["id"] == json!(id)).cloned()).map(|p| p["rights"].clone()).unwrap_or(Value::Null))
    }

    fn ids(rows: &Value) -> Vec<String> {
        rows.as_array().map(|r| r.iter().filter_map(|p| p["id"].as_str().map(String::from)).collect()).unwrap_or_default()
    }

    /// Set a cookie and localStorage key through the browser at `ws`, then read them back.
    async fn set_in_browser(&mut self, ws: &str, base: &str, k: &str, v: &str) -> R<Value> {
        let mut cdp = Cdp::connect(ws).await?;
        let sid = cdp.open(&format!("{base}/set?k={k}&v={v}")).await?;
        let mut title = Value::Null;
        for _ in 0..50 {
            title = cdp.eval(&sid, "document.title", false).await?;
            if title == json!("set-done") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let ls = cdp.eval(&sid, &format!("localStorage.getItem('ls_{k}')"), false).await?;
        Ok(json!({ "title": title, "ls": ls }))
    }

    /// What the browser at `ws` holds for the site at `base`: cookies, localStorage, the test extensions' marks.
    async fn read_browser(&mut self, ws: &str, base: &str) -> R<Value> {
        let host = url::Url::parse(base).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
        let mut cdp = Cdp::connect(ws).await?;
        let sid = cdp.open(&format!("{base}/")).await?;
        let page = cdp
            .eval(
                &sid,
                "JSON.stringify({cookie: document.cookie, ls: Object.assign({}, localStorage), \
                 team_ext: document.documentElement.dataset.liveTeam || null, \
                 lib_ext: document.documentElement.dataset.liveLib || null})",
                false,
            )
            .await?;
        let page: Value = serde_json::from_str(page.as_str().unwrap_or("{}")).unwrap_or(Value::Null);
        let cookies = cdp.cookies().await?;
        let targets = cdp.targets().await?;
        let ext: Vec<String> = targets
            .iter()
            .filter_map(|t| t["url"].as_str())
            .filter(|u| u.starts_with("chrome-extension://"))
            .map(String::from)
            .collect();
        Ok(json!({ "cookies": cookie_pairs(&cookies, &host), "page": page, "extension_targets": ext }))
    }

    /// The browser's bookmark tree, as chrome://bookmarks reads it.
    async fn bookmarks_in_browser(&mut self, ws: &str) -> R<Value> {
        let mut cdp = Cdp::connect(ws).await?;
        let sid = cdp.open("chrome://bookmarks/").await?;
        let tree = cdp
            .eval(&sid, "chrome.bookmarks.getTree().then(t => JSON.stringify(t))", true)
            .await?;
        Ok(serde_json::from_str(tree.as_str().unwrap_or("null")).unwrap_or(Value::Null))
    }

    /// The titles of every bookmark in a tree.
    fn titles(tree: &Value, out: &mut Vec<String>) {
        match tree {
            Value::Array(a) => a.iter().for_each(|t| Self::titles(t, out)),
            Value::Object(o) => {
                if o.contains_key("url") {
                    out.push(format!("{} <{}>", o["title"].as_str().unwrap_or(""), o["url"].as_str().unwrap_or("")));
                }
                if let Some(c) = o.get("children") {
                    Self::titles(c, out);
                }
            }
            _ => {}
        }
    }

    fn pids_alive(pid: u32) -> bool {
        harness::pid_alive(pid)
    }

    fn save(&self) {
        self.report.save();
    }
}

/// Run one scenario; a harness failure ends it as failed, and the run goes on.
macro_rules! scenario {
    ($w:expr, $id:expr, $title:expr, $f:expr) => {{
        $w.report.begin($id, $title);
        let r: R = $f(&mut $w).await;
        if let Err(e) = r {
            $w.report.check(false, format!("aborted: {e}"));
        }
        $w.save();
    }};
}

// ---- TEAM ----

async fn t1(w: &mut World) -> R {
    let invite = w.server.start().await?.ok_or("harness: no admin invite printed")?;
    w.report.note(format!("server: {} (data {})", w.server.url(), w.server.data.display()));
    w.report.check(invite.starts_with(&format!("{}#eyJ", w.server.url())), format!("first run printed an admin invite for {}", w.server.url()));
    w.admin_token = split_invite(&invite).map(|(_, t)| t).unwrap_or_default();
    let learn = crate::space::client::TeamClient::new(&w.server.url(), &w.admin_token, "live-harness").map_err(|e| e.to_string())?;
    learn.call(crate::space::client::Method::GET, "/health", None).await.map_err(|e| e.to_string())?;
    w.key = learn.server_key().ok_or("harness: the server proved no key")?;
    let st = w.admin.call("join", json!({ "invite": invite })).await?;
    w.team = st["space"]["team_id"].as_str().unwrap_or_default().to_string();
    let admin_link = st["teams"].as_array().and_then(|t| t.first()).cloned().unwrap_or_default();
    w.report.check(!w.team.is_empty() && admin_link["admin"] == json!(true), format!("admin joined team {} as admin", w.team));
    for f in ["Shop", "Other"] {
        let r = w.admin.call("admin_folder_create", json!({ "name": f })).await?;
        w.report.note(format!("folder made: {}", short(&r)));
    }
    let ma = w.admin.call("admin_member_create", json!({ "name": "Member A" })).await?;
    let mb = w.admin.call("admin_member_create", json!({ "name": "Member B" })).await?;
    w.member_a = ma["member"]["id"].as_str().unwrap_or_default().into();
    w.member_b = mb["member"]["id"].as_str().unwrap_or_default().into();
    let (ia, ib) = (ma["invite"].as_str().unwrap_or_default().to_string(), mb["invite"].as_str().unwrap_or_default().to_string());
    w.token_a = split_invite(&ia).map(|(_, t)| t).unwrap_or_default();
    let by_ip = |i: &str| i.starts_with(&format!("http://127.0.0.1:{}#stm_", w.server.port));
    w.report.check(by_ip(&ia) && by_ip(&ib), "member invites are http://127.0.0.1:<port>#stm_… (plain http by IP)");
    let sa = w.a().call("join", json!({ "invite": ia })).await?;
    let sb = w.b.call("join", json!({ "invite": ib })).await?;
    let team = json!(w.team);
    w.report.check(sa["space"]["team_id"] == team && sb["space"]["team_id"] == team, "A and B joined by invite and are in the team space");
    let members = w.server_get(&w.admin_token, "/admin/members").await?;
    for m in members.as_array().cloned().unwrap_or_default() {
        w.report.note(format!("server member {} {} last_seen_at={}", m["id"], m["name"], m["last_seen_at"]));
    }
    let a_id = w.a.as_ref().map(|a| a.device_id.clone()).unwrap_or_default();
    w.report.note(format!("device ids: A={a_id} B={}", w.b.device_id));
    Ok(())
}

async fn t2(w: &mut World) -> R {
    let ga: Vec<Value> = grant(team_scope(), &["see", "create", "edit", "start", "cookies"]);
    let gb: Vec<Value> = grant(folder_scope("Shop"), &["see", "start", "cookies"]);
    let ra = w.admin.call("admin_set_grants", json!({ "member": w.member_a, "grants": ga })).await?;
    let rb = w.admin.call("admin_set_grants", json!({ "member": w.member_b, "grants": gb })).await?;
    w.report.note(format!("A grants: {}", short(&ra)));
    w.report.note(format!("B grants: {}", short(&rb)));
    let a_access = w.a().call("my_access", json!({})).await?;
    let b_access = w.b.call("my_access", json!({})).await?;
    w.report.check(a_access.as_array().map_or(0, |g| g.len()) == 5, format!("A's signed permission carries 5 team-wide grants: {}", short(&a_access)));
    w.report.check(
        b_access.as_array().is_some_and(|g| g.len() == 3 && g.iter().all(|x| x["scope"] == folder_scope("Shop"))),
        format!("B's signed permission carries See/Start/Cookies on folder Shop only: {}", short(&b_access)),
    );
    Ok(())
}

async fn t3(w: &mut World) -> R {
    let p = w.a().call("create_profile", json!({ "name": "Team shop", "folder": "Shop" })).await?;
    let q = w.a().call("create_profile", json!({ "name": "Team other", "folder": "Other" })).await?;
    w.p = p["id"].as_str().unwrap_or_default().into();
    w.q = q["id"].as_str().unwrap_or_default().into();
    w.report.note(format!("A created P={} in Shop, Q={} in Other", w.p, w.q));
    let row0 = w.row(&w.p.clone()).await?;
    w.report.note(format!("server row P before any start: session_rev={} session_size={}", row0["session_rev"], row0["session_size"]));
    let id = w.p.clone();
    let l = w.a().call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("harness: no CDP address")?.to_string();
    w.report.note(format!("A started P: pid {} in {} ms, CDP {}", l["pid"], l["ms"], ws));
    let copy = w.copy_dir(w.a.as_ref().unwrap(), &w.p);
    w.report.check(copy.join("udd").is_dir(), format!("A's copy is under team-open: {}", copy.display()));
    let base = w.site_url("");
    let set = w.set_in_browser(&ws, &base, "a1", "fromA").await?;
    let read = w.read_browser(&ws, &base).await?;
    w.report.note(format!("A's browser after /set: {} / {}", short(&set), short(&read)));
    let hits = w.site.hits.lock().unwrap().clone();
    w.report.note(format!("test site saw: {hits:?}"));
    let stop = w.a().call("stop", json!({ "id": id })).await?;
    w.report.note(format!("A closed P in {} ms; events {}", stop["closed_ms"], short(&stop["events"])));
    let row = w.row(&w.p.clone()).await?;
    let (rev, size) = (row["session_rev"].as_u64().unwrap_or(0), row["session_size"].as_u64().unwrap_or(0));
    w.report.check(rev == 1, format!("server session_rev of P is 1 after A's close (got {rev})"));
    w.report.check(size > 10_000 && size < 100 * 1024 * 1024, format!("session size is sane: {size} bytes"));
    let packed: Vec<String> = w.a.as_ref().unwrap().log(&w.logs).lines().filter(|l| l.contains("session packed")).map(String::from).collect();
    w.report.note(format!("A's log: {}", packed.join(" ; ")));
    w.report.check(!copy.exists(), format!("A's copy wiped after close ({})", copy.display()));
    w.report.check(row["open_on"].is_null(), format!("lease given back: open_on={}", row["open_on"]));
    Ok(())
}

async fn t4(w: &mut World) -> R {
    let rows = w.b.call("profiles", json!({})).await?;
    let ids = World::ids(&rows);
    w.report.check(ids == vec![w.p.clone()], format!("B lists only P from Shop, not Q from Other: {ids:?}"));
    let id = w.p.clone();
    let l = w.b.call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("harness: no CDP address")?.to_string();
    w.report.note(format!("B started P: pid {} in {} ms", l["pid"], l["ms"]));
    let base = w.site_url("");
    let read = w.read_browser(&ws, &base).await?;
    w.report.note(format!("B's browser: {}", short(&read)));
    let cookies: Vec<String> = serde_json::from_value(read["cookies"].clone()).unwrap_or_default();
    w.report.check(cookies.contains(&"srv_a1=fromA".to_string()), "B sees A's HttpOnly server cookie srv_a1=fromA");
    w.report.check(cookies.contains(&"js_a1=fromA".to_string()), "B sees A's page cookie js_a1=fromA");
    w.report.check(read["page"]["ls"]["ls_a1"] == json!("fromA"), "B sees A's localStorage ls_a1=fromA");
    let row = w.row(&w.p.clone()).await?;
    w.report.note(format!("server row while B has it: open_on={}", row["open_on"]));
    // Left open for T5.
    std::fs::write(w.out.join("b_ws.txt"), &ws).ok();
    Ok(())
}

async fn t5(w: &mut World) -> R {
    let id = w.p.clone();
    let r = w.a().call("launch", json!({ "id": id })).await;
    let want = "this profile is open on Device B: close it there first";
    match &r {
        Err(e) => w.report.check(e == want, format!("A's start refused with exact text: \"{e}\"")),
        Ok(v) => w.report.check(false, format!("A's start was not refused: {}", short(v))),
    };
    let rows = w.a().call("profiles", json!({})).await?;
    let mine = rows.as_array().and_then(|r| r.iter().find(|p| p["id"] == json!(id)).cloned()).unwrap_or_default();
    w.report.note(format!("A's list row for P: open_on={}", mine["open_on"]));
    w.report.check(mine["open_on"]["device_name"] == json!("Device B"), "A's list shows P open on Device B");
    let copy = w.copy_dir(w.a.as_ref().unwrap(), &w.p);
    tokio::time::sleep(Duration::from_millis(500)).await;
    w.report.check(!copy.exists(), "the refused start left no copy on A");
    Ok(())
}

async fn t6(w: &mut World) -> R {
    let ws = std::fs::read_to_string(w.out.join("b_ws.txt")).map_err(|e| e.to_string())?;
    let base = w.site_url("");
    let set = w.set_in_browser(&ws, &base, "b1", "fromB").await?;
    w.report.note(format!("B set b1: {}; B keeps the browser open 35 s (past the cookie store's 30 s commit) before closing", short(&set)));
    tokio::time::sleep(Duration::from_secs(35)).await;
    let id = w.p.clone();
    let stop = w.b.call("stop", json!({ "id": id })).await?;
    w.report.note(format!("B closed P in {} ms", stop["closed_ms"]));
    let row = w.row(&id).await?;
    w.report.check(row["session_rev"] == json!(2), format!("session_rev 2 after B's close (got {})", row["session_rev"]));
    let l = w.a().call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let read = w.read_browser(&ws, &base).await?;
    w.report.note(format!("A's browser: {}", short(&read)));
    let cookies: Vec<String> = serde_json::from_value(read["cookies"].clone()).unwrap_or_default();
    w.report.check(cookies.contains(&"srv_b1=fromB".to_string()) && read["page"]["ls"]["ls_b1"] == json!("fromB"), "A sees B's cookie srv_b1 and localStorage ls_b1");
    w.a().call("stop", json!({ "id": id })).await?;
    let row = w.row(&id).await?;
    w.report.check(row["session_rev"] == json!(3), format!("session_rev 3 after A's close (got {})", row["session_rev"]));
    Ok(())
}

async fn t7(w: &mut World) -> R {
    let id = w.p.clone();
    let before = World::rights_of(&mut w.b, &id).await?;
    w.report.note(format!("B's rights on P before: {before}"));
    let gb: Vec<Value> = grant(folder_scope("Shop"), &["see", "cookies"]);
    let t0 = Instant::now();
    w.admin.call("admin_set_grants", json!({ "member": w.member_b, "grants": gb })).await?;
    let mut after = Value::Null;
    let mut took = None;
    while t0.elapsed() < Duration::from_secs(30) {
        after = World::rights_of(&mut w.b, &id).await?;
        if after["start"] == json!(false) {
            took = Some(t0.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    w.report.check(took.is_some_and(|t| t < Duration::from_secs(10)), format!("B's list shows start=false {took:?} after the admin's change (live channel): {after}"));
    let r = w.b.call("launch", json!({ "id": id })).await;
    match &r {
        Err(e) => w.report.check(e == "not allowed in this team: needs start on the profile", format!("B's start refused: \"{e}\"")),
        Ok(v) => w.report.check(false, format!("B's start was not refused: {}", short(v))),
    };
    let ev = w.b.call("events", json!({})).await?;
    let perm_events: Vec<&Value> = ev.as_array().map(|a| a.iter().filter(|e| e["event"] == json!("store-changed")).collect()).unwrap_or_default();
    w.report.note(format!("B's window was told store-changed {} times so far", perm_events.len()));
    Ok(())
}

/// Start back for B, a team bookmark by A, and B's next start with folder-only rights.
async fn t8(w: &mut World) -> R {
    let id = w.p.clone();
    let gb: Vec<Value> = grant(folder_scope("Shop"), &["see", "start", "cookies"]);
    w.admin.call("admin_set_grants", json!({ "member": w.member_b, "grants": gb })).await?;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) && World::rights_of(&mut w.b, &id).await?["start"] != json!(true) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let url = w.site_url("/?bookmark=team");
    let bm = w.a().call("bookmark_save", json!({ "entry": { "title": "Live team bookmark", "url": url, "folder": "" } })).await?;
    w.report.note(format!("A saved team bookmark: {}", short(&bm)));
    let srv = w.server_get(&w.admin_token, "/items/bookmark").await?;
    w.report.note(format!("server /items/bookmark (admin): {} item(s)", srv.as_array().map_or(0, |a| a.len())));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let b_list = w.b.call("bookmark_list", json!({})).await.unwrap_or(json!("refused"));
    w.report.note(format!("B's bookmark_list (See on folder Shop only): {}", short(&b_list)));
    let look = b_session_look(w, &id).await?;
    w.report.check(look["bookmark_in_browser"] == json!(true), "with See+Start+Cookies on folder Shop only, A's team bookmark is in B's browser at B's next start");
    Ok(())
}

/// A team extension by A on P; B's next start with folder-only rights.
async fn t9(w: &mut World) -> R {
    let id = w.p.clone();
    let zip = w.out.join("ext/live-team-ext.zip");
    let ext = w.a().call("extension_import", json!({ "path": zip })).await?;
    let ext_id = ext[0]["id"].as_str().ok_or("harness: no extension id")?.to_string();
    w.report.note(format!("A imported team extension {ext_id}: {}", short(&ext)));
    let srv = w.server_get(&w.admin_token, "/items/extension").await?;
    w.report.note(format!(
        "server /items/extension: {}",
        srv.as_array().map(|a| a.iter().map(|i| format!("{} package={}", i["id"], i["package"])).collect::<Vec<_>>().join(", ")).unwrap_or_default()
    ));
    let saved = w.a().call("edit_profile", json!({ "id": id, "meta": { "extensions": [ext_id] } })).await?;
    w.report.note(format!("A assigned it to P: extensions={}", saved["extensions"]));
    tokio::time::sleep(Duration::from_secs(2)).await;
    let look = b_session_look(w, &id).await?;
    w.report.check(look["extension_loaded"] == json!(true), "with folder-only rights, the team extension assigned to P loads in B's browser");
    let left_out: Vec<String> = w.b.log(&w.logs).lines().filter(|l| l.contains("left out")).map(String::from).collect();
    w.report.note(format!("B's log: {left_out:?}"));
    Ok(())
}

/// The same two with See on the whole team for B, as items are seen all together or not at all.
async fn t9b(w: &mut World) -> R {
    let id = w.p.clone();
    let mut gb: Vec<Value> = grant(folder_scope("Shop"), &["see", "start", "cookies"]);
    gb.extend(grant(team_scope(), &["see"]));
    w.admin.call("admin_set_grants", json!({ "member": w.member_b, "grants": gb })).await?;
    let t0 = Instant::now();
    let (mut b_bm, mut b_ext) = (Value::Null, Value::Null);
    while t0.elapsed() < Duration::from_secs(20) {
        b_bm = w.b.call("bookmark_list", json!({})).await.unwrap_or(Value::Null);
        b_ext = w.b.call("extension_list", json!({})).await.unwrap_or(Value::Null);
        if b_bm.as_array().is_some_and(|a| !a.is_empty()) && b_ext.as_array().is_some_and(|a| !a.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    w.report.note(format!("{:?} after See@team: B's bookmark_list {} ; extension_list {}", t0.elapsed(), short(&b_bm), short(&b_ext)));
    let look = b_session_look(w, &id).await?;
    w.report.check(look["bookmark_in_browser"] == json!(true), "A's team bookmark is in B's browser (chrome.bookmarks) at B's next start");
    // An extension loaded before in the same browser data starts its worker only on an event.
    w.report.check(
        look["extension_loaded"] == json!(true) || look["extension_targets"].as_array().is_some_and(|a| !a.is_empty()),
        format!("the team extension runs in B's browser: content script ran={}, extension targets {}", look["extension_loaded"], look["extension_targets"]),
    );
    w.report.check(look["ext_dir_while_open"].as_array().is_some_and(|a| !a.is_empty()), format!("while open, B's copy holds the unpacked extension: {}", look["ext_dir_while_open"]));
    w.report.check(look["ext_dir_after_close"] == json!(false), format!("after close the extension folder is gone ({})", look["ext_dir"]));
    Ok(())
}

/// B starts P, and what its browser and its copy hold is read; then B closes it.
async fn b_session_look(w: &mut World, id: &str) -> R<Value> {
    let l = w.b.call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let copy = w.copy_dir(&w.b, id);
    let ext_dir = copy.join("ext");
    let unpacked: Vec<String> = std::fs::read_dir(&ext_dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    let tree = w.bookmarks_in_browser(&ws).await;
    let file = std::fs::read_to_string(copy.join("udd/Default/Bookmarks")).unwrap_or_default();
    let mut read = Value::Null;
    for _ in 0..10 {
        read = w.read_browser(&ws, &w.site_url("")).await?;
        // Nothing unpacked: no extension to wait for.
        if read["extension_targets"].as_array().is_some_and(|a| !a.is_empty()) || unpacked.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let pid_arg = l["pid"].as_u64().unwrap_or(0) as u32;
    let argv = tokio::task::spawn_blocking(move || harness::process_cmdline(pid_arg))
        .await
        .unwrap_or_default();
    let load = argv.split_whitespace().filter(|a| a.starts_with("--load-extension") || a.starts_with("--disable-extensions-except")).collect::<Vec<_>>().join(" ");
    w.b.call("stop", json!({ "id": id })).await?;
    let mut titles = Vec::new();
    match &tree {
        Ok(t) => World::titles(t, &mut titles),
        Err(e) => w.report.note(format!("chrome://bookmarks not read: {e}")),
    }
    w.report.note(format!("B's browser bookmarks (chrome.bookmarks.getTree): {titles:?}; the Bookmarks file names it: {}", file.contains("Live team bookmark")));
    w.report.note(format!("B's browser: {}", short(&read)));
    w.report.note(format!("B's copy ext/: {unpacked:?}; engine switches: {}", if load.is_empty() { "(no extension switches)".to_string() } else { load }));
    Ok(json!({
        "bookmark_in_browser": titles.iter().any(|t| t.starts_with("Live team bookmark")),
        "extension_targets": read["extension_targets"],
        "extension_loaded": read["page"]["team_ext"] == json!("team"),
        "ext_dir": ext_dir.display().to_string(),
        "ext_dir_while_open": unpacked,
        "ext_dir_after_close": ext_dir.exists(),
    }))
}

async fn t10(w: &mut World) -> R {
    let id = w.p.clone();
    let rev0 = w.row(&id).await?["session_rev"].as_u64().unwrap_or(0);
    let l = w.b.call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let browser = l["pid"].as_u64().unwrap_or(0) as u32;
    let base = w.site_url("");
    w.set_in_browser(&ws, &base, "gone", "dropped").await?;
    let since = w.b.call("now", json!({})).await?.as_u64().unwrap_or(0);
    let t0 = Instant::now();
    w.admin.call("admin_member_delete", json!({ "member": w.member_b })).await?;
    let closed = w.b.call("wait_closed", json!({ "id": id, "since": since, "secs": 60 })).await;
    let took = t0.elapsed();
    match &closed {
        Ok(c) => {
            let outcome: Vec<String> = c["events"]
                .as_array()
                .map(|a| a.iter().filter(|e| e["event"] == json!("team-session")).map(|e| e["payload"]["outcome"].as_str().unwrap_or("").to_string()).collect())
                .unwrap_or_default();
            w.report.check(outcome == vec!["discarded".to_string()], format!("B's open session closed {took:?} after the removal, outcome {outcome:?}"));
        }
        Err(e) => {
            w.report.check(false, format!("B's open session did not close: {e}"));
        }
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    w.report.check(!World::pids_alive(browser), format!("B's browser pid {browser} is gone"));
    let row = w.row(&id).await?;
    w.report.check(row["session_rev"].as_u64() == Some(rev0), format!("server session_rev unchanged ({rev0} -> {}): nothing of B's was uploaded", row["session_rev"]));
    w.report.check(row["open_on"].is_null(), format!("B's lease freed with the member: open_on={}", row["open_on"]));
    w.report.check(!w.copy_dir(&w.b, &id).exists(), "B's copy wiped");
    let st = w.b.call("state", json!({})).await?;
    let link = st["space"]["teams"].as_array().and_then(|t| t.first()).cloned().unwrap_or_default();
    w.report.check(st["space"]["space"]["kind"] == json!("personal") && link["revoked"] == json!(true), format!("B is back in personal, team marked revoked: space={} revoked={}", st["space"]["space"], link["revoked"]));
    let sw = w.b.call("switch", json!({ "team": w.team })).await;
    w.report.note(format!("B's switch to the team: {sw:?}"));
    w.report.check(sw.as_ref().is_err_and(|e| e.contains("withdrew this launcher's access")), "B cannot switch back to the team");
    let r = w.b.call("launch", json!({ "id": id })).await;
    w.report.note(format!("B's start of P now: {}", match &r { Ok(v) => short(v), Err(e) => e.clone() }));
    w.report.check(r.is_err(), "B cannot start P any more");
    let warn: Vec<String> = w.b.log(&w.logs).lines().filter(|l| l.contains("WARNING")).map(String::from).collect();
    w.report.note(format!("B's warnings: {}", warn.join(" ; ")));
    Ok(())
}

async fn t11(w: &mut World) -> R {
    let id = w.p.clone();
    let l = w.a().call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    w.a_browser = l["pid"].as_u64().unwrap_or(0) as u32;
    let base = w.site_url("");
    let read = w.read_browser(&ws, &base).await?;
    let cookies: Vec<String> = serde_json::from_value(read["cookies"].clone()).unwrap_or_default();
    w.report.check(!cookies.iter().any(|c| c.starts_with("srv_gone")), format!("B's discarded cookie is not in the team's session: {cookies:?}"));
    w.set_in_browser(&ws, &base, "k9", "kill9").await?;
    let rev0 = w.row(&id).await?["session_rev"].as_u64().unwrap_or(0);
    let copy = w.copy_dir(w.a.as_ref().unwrap(), &id);
    let mine = harness::reaper_lines(&copy.display().to_string());
    w.report.note(format!("A's reaper before the kill: {mine:?}"));
    let a_pid = w.a().pid;
    let t0 = Instant::now();
    w.a.take().unwrap().kill9().await;
    w.report.note(format!("kill -9 {a_pid} (A's launcher) with P open"));
    let mut saved = None;
    let mut gone = None;
    let mut wiped = None;
    while t0.elapsed() < Duration::from_secs(60) && (saved.is_none() || gone.is_none() || wiped.is_none()) {
        if saved.is_none() && w.row(&id).await?["session_rev"].as_u64().unwrap_or(0) > rev0 {
            saved = Some(t0.elapsed());
        }
        if gone.is_none() && !World::pids_alive(w.a_browser) {
            gone = Some(t0.elapsed());
        }
        if wiped.is_none() && !copy.exists() {
            wiped = Some(t0.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let row = w.row(&id).await?;
    w.report.check(gone.is_some(), format!("the reaper closed A's browser: {gone:?}"));
    w.report.check(saved.is_some_and(|t| t <= Duration::from_secs(25)), format!("session uploaded within 25 s: {saved:?} (session_rev {rev0} -> {})", row["session_rev"]));
    w.report.check(wiped.is_some(), format!("copy wiped on disk: {wiped:?} ({})", copy.display()));
    w.report.check(row["open_on"].is_null(), format!("lease given back: open_on={}", row["open_on"]));
    // A's launcher again, on the same data.
    let how = harness::Spawn { engine: &w.engine, fp: &w.fp, logs: &w.logs };
    let a = Dev::spawn("Device A", "a", w.out.join("devices/a"), &how).await?;
    w.a = Some(a);
    let t0 = Instant::now();
    let at_once = w.a().call("launch", json!({ "id": id })).await;
    w.report.check(at_once.is_ok(), format!("a start right after the launcher came back: {}", match &at_once { Ok(_) => "started".to_string(), Err(e) => format!("refused: \"{e}\"") }));
    if at_once.is_ok() {
        w.a().call("stop", json!({ "id": id })).await?;
    }
    let mut rights = Value::Null;
    while t0.elapsed() < Duration::from_secs(30) {
        rights = World::rights_of(w.a(), &id).await?;
        if rights["start"] == json!(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    w.report.note(format!("A's rights on P {:?} after the restart: {rights}", t0.elapsed()));
    let l = w.a().call("launch", json!({ "id": id })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let read = w.read_browser(&ws, &base).await?;
    let cookies: Vec<String> = serde_json::from_value(read["cookies"].clone()).unwrap_or_default();
    w.report.check(cookies.contains(&"srv_k9=kill9".to_string()), format!("after a restart A opens P with the cookie set before the kill: {cookies:?}"));
    w.a().call("stop", json!({ "id": id })).await?;
    Ok(())
}

// ---- DIAGNOSTIC ----

/// The cookies the profile's own store on disk holds for `host`.
fn cookies_on_disk(udd: &Path, host: &str) -> Vec<String> {
    let mut out = Vec::new();
    for f in ["Default/Cookies", "Default/Network/Cookies"] {
        let p = udd.join(f);
        if !p.exists() {
            continue;
        }
        let Ok(db) = rusqlite::Connection::open_with_flags(&p, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { continue };
        let Ok(mut q) = db.prepare("SELECT name FROM cookies WHERE host_key = ?1 ORDER BY name") else { continue };
        let rows = q.query_map([host], |r| r.get::<_, String>(0)).map(|r| r.flatten().collect::<Vec<_>>()).unwrap_or_default();
        out.extend(rows);
    }
    out
}

/// A personal profile on A: a cookie set, then closed; what its own store keeps each time.
async fn d1(w: &mut World) -> R {
    let p = w.a().call("create_profile", json!({ "name": "Flush probe", "folder": "" })).await?;
    let id = p["id"].as_str().unwrap_or_default().to_string();
    let udd = harness::udd_dir_for(&w.a.as_ref().unwrap().data(), w.engine_kind, &id);
    let base = w.site_url("");
    let is_shardx = w.engine_kind == crate::engine::BrowserEngine::ShardX;
    let mut bus_quit = (false, false);
    let mut cases: Vec<(&str, &str, u64)> = vec![
        ("m0", "Stop (the launcher's)", 0u64),
        ("m1", "SIGINT/Term", 0),
        ("m2", "CDP Browser.close", 0),
        ("m3", "Stop (the launcher's) after 35 s", 35),
    ];
    if is_shardx {
        cases.push(("m4", "Stop of a bus start", 0));
    }
    for (k, how, wait) in cases {
        let l = w.a().call(if k == "m4" { "launch_bus" } else { "launch" }, json!({ "id": id })).await?;
        let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
        let pid = l["pid"].as_u64().unwrap_or(0) as u32;
        w.set_in_browser(&ws, &base, k, "1").await?;
        tokio::time::sleep(Duration::from_secs(wait)).await;
        if k == "m4" {
            let t = Instant::now();
            while !bus_quit.0 && t.elapsed() < Duration::from_secs(15) {
                bus_quit.0 = w.a().call("bus_quits", json!({ "id": id })).await?.as_bool().unwrap_or(false);
                if !bus_quit.0 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
            w.report.note(format!("bus start: the engine offered the quit: {} (after {:?})", bus_quit.0, t.elapsed()));
        }
        let log_before = w.a.as_ref().unwrap().log(&w.logs).len();
        let since = w.a().call("now", json!({})).await?.as_u64().unwrap_or(0);
        let t0 = Instant::now();
        match k {
            "m1" => {
                #[cfg(unix)]
                if let Some(p) = libc::pid_t::try_from(pid).ok().filter(|&p| p > 0) {
                    // SAFETY: `p` is a positive `pid_t` validated above.
                    unsafe { libc::kill(p, libc::SIGINT) };
                }
                #[cfg(windows)]
                let _ = tokio::task::spawn_blocking(move || harness::kill_pid_term(pid)).await;
                w.a().call("wait_closed", json!({ "id": id, "since": since, "secs": 60 })).await?;
            }
            "m2" => {
                let mut cdp = Cdp::connect(&ws).await?;
                let _ = cdp.call("Browser.close", json!({}), None).await;
                w.a().call("wait_closed", json!({ "id": id, "since": since, "secs": 60 })).await?;
            }
            _ => {
                w.a().call("stop", json!({ "id": id })).await?;
            }
        }
        let took = t0.elapsed();
        let on_disk = cookies_on_disk(&udd, "127.0.0.1");
        let kept = on_disk.iter().any(|c| c == &format!("srv_{k}"));
        w.report.note(format!("{how}: closed in {took:?}; srv_{k} on disk: {kept}; store holds {on_disk:?}"));
        if k == "m4" {
            let log = w.a.as_ref().unwrap().log(&w.logs);
            let asked: Vec<&str> = log.get(log_before..).unwrap_or("").lines().filter(|l| l.contains("[tracker]") && l.contains("asked")).collect();
            bus_quit.1 = asked.iter().any(|l| l.contains("asked to close by the bus quit"));
            w.report.note(format!("Stop of the bus start, the launcher's log: {asked:?}"));
        }
    }
    let row = |s: &str| w.report.rows.last().map(|r| r.evidence.iter().any(|e| e.starts_with(s) && e.contains("on disk: true"))).unwrap_or(false);
    let (stop, int, close, late, bus) = (row("Stop (the launcher's): "), row("SIGINT/Term"), row("CDP Browser.close"), row("Stop (the launcher's) after"), row("Stop of a bus start"));
    w.report.check(stop, "a cookie set just before the launcher's Stop is on disk after it");
    w.report.check(int && close && late, format!("SIGINT/Term kept it: {int}; Browser.close kept it: {close}; Stop after 35 s kept it: {late}"));
    if is_shardx {
        w.report.check(
            bus_quit.0 && bus_quit.1 && bus,
            format!("a bus start: the engine offered the quit: {}; Stop took it: {}; the cookie on disk: {bus}", bus_quit.0, bus_quit.1),
        );
    }
    Ok(())
}

// ---- SYNC ----

async fn s1(w: &mut World) -> R {
    let st = w.a().call("switch", json!({ "team": "" })).await?;
    w.report.check(st["space"]["kind"] == json!("personal"), "A switched to its personal space");
    let team = w.team.clone();
    let c = w.a().call("sync_connect", json!({ "team": team })).await?;
    w.report.note(format!("A connected sync: {}", short(&c["connection"])));
    let p = w.a().call("create_profile", json!({ "name": "Synced shop", "folder": "" })).await?;
    w.sp = p["id"].as_str().unwrap_or_default().into();
    let sp = w.sp.clone();
    let proxy_port = w.proxy.port;
    let x = w.a().call("proxy_save", json!({ "entry": { "name": "Live proxy", "kind": "http", "host": "127.0.0.1", "port": proxy_port } })).await?;
    let xid = x["id"].as_str().unwrap_or_default().to_string();
    w.a().call("bind_proxy", json!({ "id": sp, "proxy": xid })).await?;
    w.a().call("folder_add", json!({ "name": "Personal F" })).await?;
    w.a().call("set_folder", json!({ "id": sp, "folder": "Personal F" })).await?;
    let tag = w.a().call("tag_save", json!({ "tag": { "name": "warm-up", "color": "blue" } })).await?;
    let tid = tag["id"].as_str().unwrap_or_default().to_string();
    let mut by_profile = serde_json::Map::new();
    by_profile.insert(sp.clone(), json!([tid]));
    w.a().call("tag_assign", json!({ "by_profile": by_profile })).await?;
    let bm_url = w.proxied_url("/?bookmark=personal");
    w.a().call("bookmark_save", json!({ "entry": { "title": "Live personal bookmark", "url": bm_url, "folder": "" } })).await?;
    let zip = w.out.join("ext/live-lib-ext.zip");
    let ext = w.a().call("extension_import", json!({ "path": zip })).await?;
    let ext_id = ext[0]["id"].as_str().unwrap_or_default().to_string();
    w.a().call("edit_profile", json!({ "id": sp, "meta": { "extensions": [ext_id] } })).await?;
    let mut project = w.a().call("automation_create", json!({ "name": "Live project" })).await?;
    project["blocks"] = json!([{
        "id": "b1", "kind": "type", "label": "Type the password",
        "params": { "selector": "#pw", "text": "hunter2" }, "secrets": ["text"]
    }]);
    let project = w.a().call("automation_save", json!({ "project": project })).await?;
    w.report.note(format!("A made: profile {sp}, proxy {xid} (bound), folder Personal F, tag {tid}, bookmark, library extension {ext_id} (on the profile), project {} with a secret step param", project["id"]));
    w.a().call("sync_set", json!({ "ids": [sp], "on": true })).await?;
    let st = w.a().call("sync_now", json!({})).await?;
    w.report.check(st["status"]["state"] == json!("idle") && st["status"]["pending"] == json!(0), format!("A's sync settled: {}", short(&st["status"])));
    let tok = w.token_a.clone();
    let mut counts = Vec::new();
    for path in ["/me/profiles", "/me/proxies", "/me/folders", "/me/items/tag", "/me/items/bookmark", "/me/items/extension", "/me/items/automation"] {
        let v = w.server_get(&tok, path).await.unwrap_or(Value::Null);
        counts.push(format!("{path}={}", v.as_array().map_or(0, |a| a.len())));
    }
    w.report.note(format!("server, A's own space: {}", counts.join(" ")));
    w.report.check(counts.iter().all(|c| !c.ends_with("=0")), "every kind is on the server under /me");
    let srv_project = w.server_get(&tok, "/me/items/automation").await?;
    let data = srv_project[0]["data"].as_str().unwrap_or_default();
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD.decode(data).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
    w.report.check(!decoded.contains("hunter2"), "the secret param never reached the server");
    Ok(())
}

async fn s2(w: &mut World) -> R {
    let invite = w.a().call("sync_invite", json!({})).await?;
    let invite = invite.as_str().unwrap_or_default().to_string();
    w.report.check(split_invite(&invite).is_some_and(|(s, t)| s == w.server.url() && t == w.token_a), "A's sync invite is the same server and A's member token");
    let c = w.b.call("sync_connect", json!({ "invite": invite })).await?;
    w.report.note(format!("B connected: {}", short(&c["connection"])));
    let st = w.b.call("sync_now", json!({})).await?;
    w.report.note(format!("B's first sync: {}", short(&st["status"])));
    let rows = w.b.call("profiles", json!({})).await?;
    let mine = rows.as_array().and_then(|r| r.iter().find(|p| p["id"] == json!(w.sp)).cloned()).unwrap_or_default();
    w.report.check(!mine.is_null(), format!("B has the profile: folder={} proxy_id={} extensions={} sync={}", mine["folder"], mine["proxy_id"], mine["extensions"], mine["sync"]));
    w.report.check(mine["folder"] == json!("Personal F"), "in its folder");
    let px = w.b.call("proxy_list", json!({})).await?;
    w.report.check(px.as_array().is_some_and(|a| a.iter().any(|p| p["name"] == json!("Live proxy") && p["id"] == mine["proxy_id"])), format!("B has the bound proxy: {}", short(&px)));
    let f = w.b.call("folder_list", json!({})).await?;
    w.report.check(f.to_string().contains("Personal F"), format!("B has the folder: {}", short(&f)));
    let t = w.b.call("tag_list", json!({})).await?;
    w.report.check(t.to_string().contains("warm-up") && t.to_string().contains(&w.sp), format!("B has the tag on the profile: {}", short(&t)));
    let bm = w.b.call("bookmark_list", json!({})).await?;
    w.report.check(bm.to_string().contains("Live personal bookmark"), format!("B has the bookmark: {}", short(&bm)));
    let ex = w.b.call("extension_list", json!({})).await?;
    w.report.check(ex.to_string().contains("Live Lib Ext"), format!("B has the library extension: {}", short(&ex)));
    let pb = w.b.call("automation_list", json!({})).await?;
    let pa = w.a().call("automation_list", json!({})).await?;
    let text = |v: &Value| v[0]["blocks"][0]["params"]["text"].clone();
    w.report.check(text(&pb) == json!("") && text(&pa) == json!("hunter2"), format!("the secret step param is blank on B ({}) and filled on A ({})", text(&pb), text(&pa)));
    Ok(())
}

async fn s3(w: &mut World) -> R {
    let sp = w.sp.clone();
    let hits0 = w.proxy.log.lock().unwrap().len();
    let l = w.a().call("launch", json!({ "id": sp })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let base = w.proxied_url("");
    let set = w.set_in_browser(&ws, &base, "s1", "fromA").await?;
    let hits: Vec<String> = w.proxy.log.lock().unwrap()[hits0..].iter().filter(|h| h.contains("live.test")).cloned().collect();
    w.report.note(format!("A set s1 via the bound proxy: {} ; proxy saw {hits:?}", short(&set)));
    w.report.check(!hits.is_empty(), "A's browser went through the bound proxy");
    let r = w.b.call("launch", json!({ "id": sp })).await;
    let want = "this profile is open on Device A: close it there first";
    match &r {
        Err(e) => w.report.check(e == want, format!("B's start refused with the SYNC_REFUSALS.leased text: \"{e}\"")),
        Ok(v) => w.report.check(false, format!("B's start was not refused: {}", short(v))),
    };
    let rows = w.b.call("profiles", json!({})).await?;
    let mine = rows.as_array().and_then(|r| r.iter().find(|p| p["id"] == json!(sp)).cloned()).unwrap_or_default();
    w.report.note(format!("B's row: sync={}", mine["sync"]));
    std::fs::write(w.out.join("a_ws.txt"), ws).ok();
    Ok(())
}

async fn s4(w: &mut World) -> R {
    let sp = w.sp.clone();
    let stop = w.a().call("stop", json!({ "id": sp })).await?;
    w.report.note(format!("A closed it in {} ms", stop["closed_ms"]));
    let row = w.server_get(&w.token_a, &format!("/me/profiles/{sp}")).await?;
    w.report.note(format!("server /me row: session_rev={} session_size={} open_on={}", row["session_rev"], row["session_size"], row["open_on"]));
    let hits0 = w.proxy.log.lock().unwrap().len();
    let l = w.b.call("launch", json!({ "id": sp })).await?;
    let ws = l["ws"].as_str().ok_or("no CDP")?.to_string();
    let read = w.read_browser(&ws, &w.proxied_url("")).await?;
    w.report.note(format!("B's browser: {}", short(&read)));
    let cookies: Vec<String> = serde_json::from_value(read["cookies"].clone()).unwrap_or_default();
    w.report.check(cookies.contains(&"srv_s1=fromA".to_string()) && read["page"]["ls"]["ls_s1"] == json!("fromA"), "B opens it with A's cookie and localStorage");
    let hits: Vec<String> = w.proxy.log.lock().unwrap()[hits0..].iter().filter(|h| h.contains("live.test")).cloned().collect();
    w.report.check(!hits.is_empty(), format!("B's browser used the synced bound proxy: {hits:?}"));
    w.report.check(read["page"]["lib_ext"] == json!("lib"), "the synced library extension runs in B's browser");
    w.b.call("stop", json!({ "id": sp })).await?;
    Ok(())
}

async fn s5(w: &mut World) -> R {
    let sp = w.sp.clone();
    w.server.stop().await;
    w.report.note("team server stopped (SIGTERM)");
    let saved = w.b.call("edit_profile", json!({ "id": sp, "config": { "notes": "offline edit by B" } })).await?;
    w.report.note(format!("B edited the profile offline: notes={}", saved["notes"]));
    let r = w.b.call("sync_now", json!({})).await;
    let want = format!("the sync server at 127.0.0.1:{} did not answer", w.server.port);
    match &r {
        Err(e) => w.report.check(*e == want, format!("B's sync now refused: \"{e}\"")),
        Ok(v) => w.report.check(false, format!("B's sync went: {}", short(v))),
    };
    let first = w.b.call("sync_state", json!({})).await?;
    w.report.check(first["status"]["pending"].as_u64().unwrap_or(0) >= 1, format!("B's status right after the refused sync now counts the edit: {}", short(&first["status"])));
    let t0 = Instant::now();
    let mut st = first.clone();
    while t0.elapsed() < Duration::from_secs(20) && st["status"]["pending"].as_u64().unwrap_or(0) == 0 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        st = w.b.call("sync_state", json!({})).await?;
    }
    w.report.check(st["status"]["pending"].as_u64().unwrap_or(0) >= 1, format!("B's outbox holds it {:?} later: {}", t0.elapsed(), short(&st["status"])));
    w.server.start().await?;
    w.report.note("team server started again on the same data");
    let st = w.b.call("sync_now", json!({})).await?;
    w.report.check(st["status"]["pending"] == json!(0) && st["status"]["state"] == json!("idle"), format!("B's outbox flushed: {}", short(&st["status"])));
    w.a().call("sync_now", json!({})).await?;
    let pa = w.a().call("profile_get", json!({ "id": sp })).await?;
    w.report.check(pa["notes"] == json!("offline edit by B"), format!("A has B's offline edit after its sync: notes={}", pa["notes"]));
    Ok(())
}

async fn s6(w: &mut World) -> R {
    let sp = w.sp.clone();
    w.a().call("edit_profile", json!({ "id": sp, "config": { "notes": "edit on A" } })).await?;
    w.b.call("edit_profile", json!({ "id": sp, "config": { "notes": "edit on B" } })).await?;
    for _ in 0..2 {
        w.a().call("sync_now", json!({})).await?;
        w.b.call("sync_now", json!({})).await?;
    }
    w.a().call("sync_now", json!({})).await?;
    let mut both = Vec::new();
    for dev in ["A", "B"] {
        let rows = if dev == "A" { w.a().call("profiles", json!({})).await? } else { w.b.call("profiles", json!({})).await? };
        let shown: Vec<String> = rows
            .as_array()
            .map(|r| r.iter().filter(|p| p["name"].as_str().unwrap_or("").starts_with("Synced shop")).map(|p| format!("{} [{}] notes={}", p["name"].as_str().unwrap_or(""), p["id"].as_str().unwrap_or(""), p["notes"])).collect())
            .unwrap_or_default();
        w.report.note(format!("{dev}'s rows: {shown:?}"));
        both.push(shown);
    }
    for (dev, shown) in ["A", "B"].iter().zip(&both) {
        let copy = shown.iter().any(|s| s.contains("(conflict copy)"));
        let a_kept = shown.iter().any(|s| s.contains("\"edit on A\""));
        let b_kept = shown.iter().any(|s| s.contains("\"edit on B\""));
        w.report.check(copy && a_kept && b_kept, format!("{dev} has a \"(conflict copy)\" and both edits are kept"));
    }
    Ok(())
}

async fn s7(w: &mut World) -> R {
    let before = w.server_get(&w.token_a, "/me/profiles").await?;
    let d = w.a().call("sync_disconnect", json!({ "remove": true })).await?;
    w.report.note(format!("A disconnected with removeFromServer: connection={}", d["connection"]));
    let mut left = Vec::new();
    for path in ["/me/profiles", "/me/proxies", "/me/items/bookmark", "/me/items/extension", "/me/items/automation", "/me/items/tag"] {
        let v = w.server_get(&w.token_a, path).await.unwrap_or(Value::Null);
        left.push(format!("{path}={}", v.as_array().map_or(0, |a| a.len())));
    }
    w.report.check(left.iter().all(|c| c.ends_with("=0")), format!("server copies gone ({} profiles before): {}", before.as_array().map_or(0, |a| a.len()), left.join(" ")));
    let rows = w.a().call("profiles", json!({})).await?;
    let kept: Vec<String> = rows.as_array().map(|r| r.iter().map(|p| p["name"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default();
    w.report.check(kept.iter().any(|n| n == "Synced shop"), format!("A's local profiles stay: {kept:?}"));
    let st = w.b.call("sync_now", json!({})).await;
    let st = match st {
        Ok(v) => v,
        Err(e) => json!({ "refused": e }),
    };
    w.report.note(format!("B's next sync: {}", short(&st)));
    Ok(())
}

// ---- the failure-mode run ----

#[path = "live_e2e_more.rs"]
mod more;

// ---- the run ----

/// A tiny MV3 extension: a service worker, and a content script that marks the page.
fn make_extension(dir: &Path, name: &str, mark: &str, value: &str) -> PathBuf {
    use std::io::Write;
    let manifest = json!({
        "manifest_version": 3, "name": name, "version": "1.0",
        "background": { "service_worker": "bg.js" },
        "content_scripts": [{ "matches": ["<all_urls>"], "js": ["cs.js"], "run_at": "document_start" }]
    });
    let zip_path = dir.join(format!("{}.zip", name.to_lowercase().replace(' ', "-")));
    let f = std::fs::File::create(&zip_path).unwrap();
    let mut z = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (n, body) in [
        ("manifest.json", manifest.to_string()),
        ("bg.js", "chrome.runtime.onInstalled.addListener(() => {});\n".to_string()),
        ("cs.js", format!("document.documentElement.dataset.{mark} = '{value}';\n")),
    ] {
        z.start_file(n, o).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
    zip_path
}

/// Browsers this run left behind: only ones started on a folder under `out`.
fn kill_leftovers(out: &Path) {
    let mark = out.display().to_string();
    for (pid, cmd) in harness::processes_matching(&mark) {
        let ours = cmd.contains(&format!("--user-data-dir={mark}")) || (cmd.contains("--reap") && cmd.contains(&mark));
        if ours {
            let preview: String = cmd.chars().take(160).collect();
            eprintln!("[live] leftover pid {pid}: {preview}");
            harness::kill_pid_hard(pid);
        }
    }
}

#[test]
#[ignore = "live: needs SHARDX_LIVE_SERVER and SHARDX_ENGINE; see the module docs"]
fn run() {
    let (Ok(server_bin), Ok(engine)) = (std::env::var(ENV_SERVER), std::env::var(ENV_ENGINE)) else {
        eprintln!("live_e2e: set {ENV_SERVER} and {ENV_ENGINE} to run it");
        return;
    };
    let engine = engine_binary(Path::new(&engine));
    assert!(engine.is_file(), "no engine at {}", engine.display());
    let engine_kind = live_engine_kind();
    let out = std::env::var(ENV_OUT)
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join(format!("shardx-live-{}", uuid::Uuid::new_v4().simple())));
    let fp = std::env::var(ENV_FP)
        .map(PathBuf::from)
        .ok()
        .or_else(|| fingerprint_near(&engine))
        .unwrap_or_else(|| {
            let p = out.join("default-fp.json");
            let _ = std::fs::create_dir_all(&out);
            let _ = std::fs::write(&p, default_fingerprint_json());
            p
        });
    let logs = out.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::create_dir_all(out.join("ext")).unwrap();
    make_extension(&out.join("ext"), "Live Team Ext", "liveTeam", "team");
    make_extension(&out.join("ext"), "Live Lib Ext", "liveLib", "lib");
    eprintln!("[live] out: {}", out.display());

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let site = harness::site().await;
        let proxy = harness::proxy(site.port).await;
        let how = harness::Spawn { engine: &engine, fp: &fp, logs: &logs };
        let admin = Dev::spawn("Admin", "admin", out.join("devices/admin"), &how).await.unwrap();
        let a = Dev::spawn("Device A", "a", out.join("devices/a"), &how).await.unwrap();
        let b = Dev::spawn("Device B", "b", out.join("devices/b"), &how).await.unwrap();
        let skew_lib = std::env::var("SHARDX_LIVE_SKEW").ok().map(PathBuf::from);
        let server_skew = out.join("server.skew");
        let d_skew = out.join("d.skew");
        std::fs::write(&server_skew, "0").unwrap();
        std::fs::write(&d_skew, "0").unwrap();
        let mut server_env = Vec::new();
        if let Some(lib) = &skew_lib {
            server_env.push(("DYLD_INSERT_LIBRARIES".to_string(), lib.display().to_string()));
            server_env.push(("SHARDX_SKEW_FILE".to_string(), server_skew.display().to_string()));
        }
        let server = Server {
            bin: PathBuf::from(&server_bin),
            data: out.join("server-data"),
            port: harness::free_port(),
            log: logs.join("server.log"),
            child: None,
            env: server_env,
        };
        let mut w = World {
            out: out.clone(),
            logs: logs.clone(),
            engine: engine.clone(),
            engine_kind,
            fp: fp.clone(),
            server,
            site,
            proxy,
            admin,
            a: Some(a),
            b,
            report: Report { rows: Vec::new(), out: out.clone() },
            key: String::new(),
            admin_token: String::new(),
            team: String::new(),
            member_a: String::new(),
            member_b: String::new(),
            token_a: String::new(),
            p: String::new(),
            q: String::new(),
            a_browser: 0,
            sp: String::new(),
            relay: None,
            c: None,
            d: None,
            e: None,
            member_c: String::new(),
            member_d: String::new(),
            token_c: String::new(),
            invite_c: String::new(),
            p2: String::new(),
            skew_lib,
            server_skew,
            d_skew,
        };
        if std::env::var("SHARDX_LIVE_SET").as_deref() == Ok("F") {
            more::run_failures(&mut w).await;
            for d in [w.a.take(), w.c.take(), w.d.take(), w.e.take()].into_iter().flatten() {
                d.exit().await;
            }
            let World { admin, b, mut server, .. } = w;
            b.exit().await;
            admin.exit().await;
            server.stop().await;
            return;
        }
        let only = std::env::var("SHARDX_LIVE_ONLY").unwrap_or_default();
        let want = |id: &str| only.is_empty() || only.split(',').any(|o| o == id);
        if want("D1") { scenario!(w, "D1", "diagnostic: a cookie set just before close, closed five ways, the fifth by the bus quit (personal profile on A)", d1); }
        scenario!(w, "T1", "server up; admin joins by the printed invite; two member invites; A and B join by invite (http by IP)", t1);
        scenario!(w, "T2", "admin grants A Create/Edit/Start/Cookies (team) and B Start+Cookies on folder Shop", t2);
        scenario!(w, "T3", "A creates a profile in Shop, starts it (real engine), sets cookie + localStorage, closes: session_rev 1", t3);
        if want("T4") { scenario!(w, "T4", "B sees only Shop's profile, starts it: A's cookie and localStorage are there", t4); }
        if want("T5") { scenario!(w, "T5", "while B has it open, A's start is refused with \"open on Device B\"", t5); }
        if want("T6") { scenario!(w, "T6", "B sets a cookie, keeps the browser 35 s, closes; A opens and sees B's changes", t6); }
        if want("T7") { scenario!(w, "T7", "admin removes Start from B live: B's rights update within seconds, a start is refused", t7); }
        if want("T8") { scenario!(w, "T8", "a team bookmark made by A is in B's browser bookmarks at B's next start (B: folder-only rights)", t8); }
        if want("T9") { scenario!(w, "T9", "a team extension imported by A and assigned to P loads in B's browser (B: folder-only rights)", t9); }
        if want("T9b") { scenario!(w, "T9b", "the same bookmark and extension once B also has See on the team; the extension folder goes after close", t9b); }
        if want("T10") { scenario!(w, "T10", "admin removes B while B has the profile open: B's session discarded, access gone", t10); }
        if want("T11") { scenario!(w, "T11", "kill -9 of A's launcher with the profile open: the reaper closes, uploads within 25 s, wipes", t11); }
        if want("S1") { scenario!(w, "S1", "A connects sync (/me, member token); makes profile+bound proxy+folder+tag+bookmark+library extension+project with a secret; syncs", s1); }
        if want("S2") { scenario!(w, "S2", "B connects with A's sync invite (same token, other device) and gets all of it; the secret is blank on B", s2); }
        if want("S3") { scenario!(w, "S3", "A opens the synced profile and sets a cookie; B's start is refused with SYNC_REFUSALS.leased", s3); }
        if want("S4") { scenario!(w, "S4", "A closes; B opens it with A's cookie", s4); }
        if want("S5") { scenario!(w, "S5", "server stopped; B edits offline (outbox); server back: flushed", s5); }
        if want("S6") { scenario!(w, "S6", "A and B edit the same profile between syncs: a \"(conflict copy)\" and both versions kept", s6); }
        if want("S7") { scenario!(w, "S7", "A disconnects with removeFromServer: server copies gone, local kept", s7); }
        // Down as the app goes down.
        if let Some(a) = w.a.take() {
            a.exit().await;
        }
        let World { admin, b, mut server, .. } = w;
        b.exit().await;
        admin.exit().await;
        server.stop().await;
    });
    kill_leftovers(&out);
    eprintln!("[live] evidence: {}", out.join("evidence.md").display());
}

// =====================================================================
// Windows x64 Chromix + Google Chrome qualification suite
// =====================================================================

mod win_qual {
    use super::*;
    use crate::engine::BrowserEngine;
    use crate::space::local::cookies::Cookie;
    use crate::space::proxy::{ProxyEntry, ProxyKind};
    use base64::Engine as _;
    use harness::{cookie_pairs, Cdp, Dev, Report, Server, R};
    use sha2::{Digest, Sha256};

    fn sha256_file(path: &Path) -> R<(u64, String)> {
        use std::io::Read;
        let mut f = std::fs::File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        let mut total = 0u64;
        loop {
            let n = f.read(&mut buf).map_err(|e| format!("read {}: {e}", path.display()))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            hasher.update(&buf[..n]);
        }
        let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok((total, hex))
    }

    fn extract_chromix_zip(zip_path: &Path, dest_dir: &Path) -> R<()> {
        let f = std::fs::File::open(zip_path).map_err(|e| format!("open zip: {e}"))?;
        let mut zip = zip::ZipArchive::new(f).map_err(|e| format!("zip: {e}"))?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| format!("zip entry: {e}"))?;
            let Some(rel) = entry.enclosed_name() else { continue };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let Some(sub) = rel_str.strip_prefix("chromix/") else { continue };
            if sub.is_empty() {
                continue;
            }
            let out_path = dest_dir.join(sub);
            if entry.is_dir() {
                std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            } else {
                if let Some(p) = out_path.parent() {
                    std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
                let mut out_f = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                std::io::copy(&mut entry, &mut out_f).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn count_files_dir(dir: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
        entries
            .flatten()
            .map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => count_files_dir(&e.path()),
                Ok(_) => 1,
                Err(_) => 0,
            })
            .sum()
    }

    async fn wait_closed_local(id: &str, within: Duration) -> R<()> {
        let t0 = Instant::now();
        while t0.elapsed() < within {
            if !crate::process::Tracker::shared().is_running(id)
                && !crate::launch::any_engine_lock_is_live(id)
                && !crate::space::profile::any_unsealed()
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("profile {id} remained running/locked after {within:?}"))
    }

    async fn create_local_profile(name: &str) -> R<String> {
        let mut m = crate::library_profile(FP_ID, None)?;
        m.insert("name".into(), Value::String(name.into()));
        let t = crate::ticket(None).map_err(|e| e.to_string())?;
        let meta = crate::save_profile_core(
            None,
            Value::Object(m),
            true,
            crate::space::Door("profile_save"),
            &t,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(meta.id)
    }

    async fn cdp_set_cookie_and_ls(ws: &str, base: &str, k: &str, v: &str) -> R<()> {
        let mut cdp = Cdp::connect(ws).await?;
        let sid = cdp.open(&format!("{base}/set?k={k}&v={v}")).await?;
        for _ in 0..50 {
            if cdp.eval(&sid, "document.title", false).await? == json!("set-done") {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("page /set did not reach set-done".into())
    }

    async fn cdp_read_site(ws: &str, base: &str) -> R<(Vec<String>, Value)> {
        let host = url::Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_default();
        let mut cdp = Cdp::connect(ws).await?;
        let sid = cdp.open(&format!("{base}/")).await?;
        let ls = cdp
            .eval(&sid, "JSON.stringify(Object.assign({}, localStorage))", false)
            .await?;
        let ls_val: Value = serde_json::from_str(ls.as_str().unwrap_or("{}")).unwrap_or(Value::Null);
        let cookies = cdp.cookies().await?;
        Ok((cookie_pairs(&cookies, &host), ls_val))
    }

    async fn set_engine(eng: Option<BrowserEngine>, chrome_path: Option<String>, browser_path: Option<String>) -> R<()> {
        let mut st = crate::settings_get()?;
        st.browser_engine = eng;
        st.chrome_path = chrome_path;
        st.browser_path = browser_path;
        crate::settings_save(st)
    }

    fn write_qual_report(report: &Report, filename_base: &str) {
        let _ = std::fs::write(
            report.out.join(format!("{filename_base}.json")),
            serde_json::to_vec_pretty(&report.rows).unwrap(),
        );
        let mut md = String::from("| # | scenario | result | checks | evidence |\n|---|---|---|---|---|\n");
        let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
        for r in &report.rows {
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                r.id,
                cell(&r.scenario),
                if r.pass { "PASS" } else { "FAIL" },
                cell(&r.checks.join("<br>")),
                cell(&r.evidence.join("<br>")),
            ));
        }
        let _ = std::fs::write(report.out.join(format!("{filename_base}.md")), md);
    }

    pub async fn run_all(
        out: PathBuf,
        chromix_exe: PathBuf,
        chromix_zip: PathBuf,
        server_bin: PathBuf,
    ) -> Report {
        let mut report = Report { rows: Vec::new(), out: out.clone() };
        let site = harness::site().await;
        let http_proxy = harness::proxy(site.port).await;
        let auth_b64 = base64::engine::general_purpose::STANDARD.encode("u1:p1");
        let http_auth_proxy = harness::http_auth_proxy(site.port, auth_b64).await;
        let socks5_auth_proxy = harness::socks5_auth_proxy(site.port, "u5".into(), "p5".into()).await;

        let fp_path = out.join("win-fp.json");
        std::fs::write(&fp_path, default_fingerprint_json()).unwrap();
        let _ = crate::fingerprints::import(&default_fingerprint_json(), Some(FP_ID.into()));

        // ---- W1: SHA-256 verification, cold install into runtime_dir, interrupted-swap recovery ----
        report.begin("W1", "Chromix bundle SHA-256 verification, cold install & interrupted-install recovery");
        let rt_dir = crate::runtime::runtime_dir().unwrap();
        let chromix_live = rt_dir.join("Chromix-Windows");
        let expected_sha = "ba5be91a09df9648f665ae9a6b680b512568543b3e46518aff46e0b5cab98557";
        match sha256_file(&chromix_zip) {
            Ok((size, digest)) => {
                report.check(size == 216_671_038, format!("zip byte size == 216671038 (got {size})"));
                report.check(digest == expected_sha, format!("zip sha256 == {expected_sha} (got {digest})"));
                let ext_res = extract_chromix_zip(&chromix_zip, &chromix_live);
                report.check(ext_res.is_ok(), format!("extracted chromix-win-x64.zip into {}: {ext_res:?}", chromix_live.display()));
            }
            Err(e) => {
                report.check(false, format!("zip sha256 check failed: {e}"));
            }
        }
        // Simulate interrupted swap (.Chromix-Windows.old + .Chromix-Windows.swap.json without live dir) and recover.
        let old_dir = rt_dir.join(".Chromix-Windows.old");
        let swap_journal = rt_dir.join(".Chromix-Windows.swap.json");
        let part_file = rt_dir.join("chromix-win-x64.zip.part");
        std::fs::write(&part_file, b"partial-aborted-download").unwrap();
        if chromix_live.is_dir() {
            std::fs::rename(&chromix_live, &old_dir).unwrap();
            let old_files = count_files_dir(&old_dir);
            let j = json!({
                "old_files": old_files,
                "record": {
                    "etag": expected_sha,
                    "version": "157.0.8103.78",
                    "build": null
                },
                "done": false
            });
            std::fs::write(&swap_journal, j.to_string()).unwrap();
            crate::runtime::recover_at_start();
            // Wait for recover_at_start's background sweep to clean `.part` and release `install_lock`
            for _ in 0..30 {
                if !part_file.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            // Also exercise post-swap manifest settlement (done=true journal left before saving manifest.json):
            if chromix_live.is_dir() {
                let j_done = json!({
                    "old_files": old_files,
                    "record": {
                        "etag": expected_sha,
                        "version": "157.0.8103.78",
                        "build": null
                    },
                    "done": true
                });
                std::fs::write(&swap_journal, j_done.to_string()).unwrap();
                crate::runtime::recover_at_start();
            }
        }
        let installed = crate::runtime::is_engine_installed(BrowserEngine::Chromix);
        let bin_path = crate::runtime::binary_for_engine(BrowserEngine::Chromix).ok();
        let st_chromix = crate::runtime::status_for(BrowserEngine::Chromix);
        report.check(installed && bin_path.as_ref().is_some_and(|p| p.is_file()), format!("recover_at_start restored Chromix-Windows: {bin_path:?}"));
        report.check(!old_dir.exists() && !swap_journal.exists(), "interrupted swap journal and .old cleaned up");
        report.check(
            st_chromix.installed && st_chromix.installed_browser_etag.as_deref() == Some(expected_sha),
            format!("status_for(Chromix).installed={} etag={:?}", st_chromix.installed, st_chromix.installed_browser_etag),
        );
        write_qual_report(&report, "chromix-evidence");

        // ---- W2: Chromix -> Chrome -> Chromix isolation, session invariants & regular Chrome untouched ----
        report.begin("W2", "Chromix -> Chrome -> Chromix isolation, running-session invariants, single-start refusal, Stop");
        let p1 = create_local_profile("WinQual P1").await.unwrap();
        let px_plain = crate::proxy_save(ProxyEntry {
            id: String::new(),
            name: "Local HTTP".into(),
            kind: ProxyKind::Http,
            host: "127.0.0.1".into(),
            port: http_proxy.port,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
        }, None).await.unwrap();
        crate::profile_bind_proxy(p1.clone(), Some(px_plain.id.clone()), None).await.unwrap();

        set_engine(Some(BrowserEngine::Chromix), None, Some(r"C:\nonexistent\ignored-browser.exe".into())).await.unwrap();
        let l1 = crate::launch::launch_profile(&p1, true, false).await;
        match l1 {
            Ok(out1) => {
                let ws1 = out1.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                let hits0 = http_proxy.log.lock().unwrap().len();
                let set1 = cdp_set_cookie_and_ls(&ws1, &format!("http://live.test:{}", site.port), "eng", "chromix").await;
                let hits: Vec<String> = http_proxy.log.lock().unwrap()[hits0..].iter().filter(|h| h.contains("live.test")).cloned().collect();
                report.check(set1.is_ok() && !hits.is_empty(), format!("Chromix started with ignored browser_path and routed via proxy: {set1:?} hits={hits:?}"));
                let _ = crate::process_kill(p1.clone()).await;
                let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
                let chromix_udd = crate::store::user_data_dir_for(&p1, BrowserEngine::Chromix).unwrap();
                let chrome_udd = crate::store::user_data_dir_for(&p1, BrowserEngine::Chrome).unwrap();
                report.check(chromix_udd.is_dir() && !chrome_udd.exists(), format!("Chromix UDD created, Chrome UDD absent: {}", chromix_udd.display()));
            }
            Err(e) => {
                report.check(false, format!("Chromix launch failed: {e}"));
            }
        }

        // Switch to Google Chrome (auto-detected, ignoring legacy browser_path).
        let detected = crate::engine::detect_chrome();
        report.note(format!("detect_chrome() = {detected:?}"));
        if detected.is_some() {
            set_engine(Some(BrowserEngine::Chrome), None, Some(r"C:\nonexistent\ignored-browser.exe".into())).await.unwrap();
            let lc = crate::launch::launch_profile(&p1, true, false).await;
            match lc {
                Ok(outc) => {
                    let wsc = outc.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                    let pid_c = outc.pid;
                    let cmdline = tokio::task::spawn_blocking(move || harness::process_cmdline(pid_c))
                        .await
                        .unwrap_or_default();
                    let chrome_udd = crate::store::user_data_dir_for(&p1, BrowserEngine::Chrome).unwrap();
                    report.check(
                        cmdline.contains(&chrome_udd.display().to_string()),
                        format!("Chrome uses ShardBrowser-owned --user-data-dir (never regular Chrome UDD): {}", chrome_udd.display()),
                    );
                    let chrome_prefs: Value = std::fs::read_to_string(chrome_udd.join("Default/Preferences"))
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or(Value::Null);
                    report.check(
                        chrome_prefs["webrtc"]["ip_handling_policy"] == json!("disable_non_proxied_udp"),
                        format!("Chrome Preferences sets webrtc.ip_handling_policy=disable_non_proxied_udp: {:?}", chrome_prefs.get("webrtc")),
                    );
                    let read_empty = cdp_read_site(&wsc, &format!("http://live.test:{}", site.port)).await;
                    report.check(
                        read_empty.as_ref().is_ok_and(|(cookies_empty, ls_empty)| {
                            !cookies_empty.iter().any(|c| c == "srv_eng=chromix") && ls_empty.get("ls_eng").is_none()
                        }),
                        format!("Chrome starts empty without Chromix cookies/storage: {read_empty:?}"),
                    );
                    let set_chrome = cdp_set_cookie_and_ls(&wsc, &format!("http://live.test:{}", site.port), "eng", "chrome").await;
                    report.check(set_chrome.is_ok(), format!("Chrome set site cookie/storage cleanly: {set_chrome:?}"));

                    // Settings edit while running must leave Chrome running; second Start refused; Stop kills Chrome.
                    set_engine(Some(BrowserEngine::Chromix), None, None).await.unwrap();
                    report.check(
                        crate::process::Tracker::shared().is_running(&p1) && harness::pid_alive(outc.pid),
                        "changing Settings to Chromix while Chrome is running leaves Chrome session alive",
                    );
                    let second = crate::launch::launch_profile(&p1, true, false).await;
                    report.check(second.is_err(), format!("second Start while Chrome running refused: {:?}", second.err()));
                    let killed = crate::process_kill(p1.clone()).await.unwrap_or(false);
                    let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
                    report.check(killed && !harness::pid_alive(outc.pid), format!("Stop ended tracked Chrome pid {} (killed={killed})", outc.pid));
                }
                Err(e) => {
                    report.check(false, format!("Chrome launch failed: {e}"));
                }
            }

            // Switch back to Chromix: resumes Chromix data without Chrome data.
            set_engine(Some(BrowserEngine::Chromix), None, None).await.unwrap();
            if let Ok(out2) = crate::launch::launch_profile(&p1, true, false).await {
                let ws2 = out2.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                let read2 = cdp_read_site(&ws2, &format!("http://live.test:{}", site.port)).await;
                report.check(
                    read2.as_ref().is_ok_and(|(cookies2, ls2)| {
                        cookies2.iter().any(|c| c == "srv_eng=chromix")
                            && !cookies2.iter().any(|c| c == "srv_eng=chrome")
                            && ls2["ls_eng"] == json!("chromix")
                    }),
                    format!("Chromix resumed own cookies/storage without Chrome leak: {read2:?}"),
                );
                let _ = crate::process_kill(p1.clone()).await;
                let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
            } else {
                report.check(false, "Chromix restart after Chrome failed");
            }
        } else {
            report.check(false, "Google Chrome not detected on host");
        }
        write_qual_report(&report, "chromix-evidence");

        // ---- W3: Chrome refusals + Chromix HTTP-auth relay + Chromix SOCKS5-auth ----
        report.begin("W3", "Chrome refusals (missing/invalid, auth proxy, webrtc=block, synced) & Chromix HTTP-auth + SOCKS5-auth proxies");
        // Chrome refusals:
        set_engine(Some(BrowserEngine::Chrome), Some(r"C:\nonexistent\bad-chrome.exe".into()), None).await.unwrap();
        let r_missing = crate::launch::launch_profile(&p1, true, false).await;
        report.check(
            r_missing.as_ref().is_err_and(|e| e.to_string().contains("does not exist")),
            format!("Chrome missing binary refused: {:?}", r_missing.err()),
        );

        set_engine(Some(BrowserEngine::Chrome), Some(chromix_exe.display().to_string()), None).await.unwrap();
        let r_chromix_as_chrome = crate::launch::launch_profile(&p1, true, false).await;
        report.check(
            r_chromix_as_chrome
                .as_ref()
                .is_err_and(|e| {
                    let s = e.to_string();
                    s.contains("not Google Chrome") || s.contains("belongs to ShardX or Chromix")
                }),
            format!("Chrome rejects Chromix binary as invalid Chrome: {:?}", r_chromix_as_chrome.err()),
        );

        // Valid Chrome + authenticated HTTP proxy refusal:
        let px_http_auth = crate::proxy_save(ProxyEntry {
            id: String::new(),
            name: "HTTP Auth".into(),
            kind: ProxyKind::Http,
            host: "127.0.0.1".into(),
            port: http_auth_proxy.port,
            username: "u1".into(),
            password: "p1".into(),
            country: String::new(),
            notes: String::new(),
        }, None).await.unwrap();
        crate::profile_bind_proxy(p1.clone(), Some(px_http_auth.id.clone()), None).await.unwrap();
        set_engine(Some(BrowserEngine::Chrome), None, None).await.unwrap();
        let r_auth = crate::launch::launch_profile(&p1, true, false).await;
        report.check(
            r_auth.as_ref().is_err_and(|e| e.to_string().contains("proxies that require authentication")),
            format!("Chrome auth proxy refused: {:?}", r_auth.err()),
        );

        // Valid Chrome + unauth proxy + webrtc=block refusal:
        crate::profile_bind_proxy(p1.clone(), Some(px_plain.id.clone()), None).await.unwrap();
        let mut p1_raw = crate::profile_get(p1.clone()).await.unwrap();
        p1_raw["webrtc"] = json!("block");
        let t = crate::ticket(None).unwrap();
        crate::save_profile_core(None, p1_raw.clone(), false, crate::space::Door("profile_save"), &t).await.unwrap();
        let r_webrtc = crate::launch::launch_profile(&p1, true, false).await;
        report.check(
            r_webrtc.as_ref().is_err_and(|e| e.to_string().contains("WebRTC \"block\" policy")),
            format!("Chrome webrtc=block refused: {:?}", r_webrtc.err()),
        );

        // Chromix webrtc=block refusal:
        set_engine(Some(BrowserEngine::Chromix), None, None).await.unwrap();
        let r_cx_webrtc = crate::launch::launch_profile(&p1, true, false).await;
        report.check(
            r_cx_webrtc.as_ref().is_err_and(|e| {
                let s = e.to_string();
                s.contains("Chromix") && s.contains("WebRTC \"block\" policy")
            }),
            format!("Chromix webrtc=block refused: {:?}", r_cx_webrtc.err()),
        );

        // Restore webrtc=auto; synced & team profile refusals on Chrome are verified against real team-server in W6.
        let mut p1_raw = crate::profile_get(p1.clone()).await.unwrap();
        p1_raw["webrtc"] = json!("auto");
        let t = crate::ticket(None).unwrap();
        crate::save_profile_core(None, p1_raw, false, crate::space::Door("profile_save"), &t).await.unwrap();

        // Chromix HTTP-auth proxy (via proxy_relay.rs):
        set_engine(Some(BrowserEngine::Chromix), None, None).await.unwrap();
        crate::profile_bind_proxy(p1.clone(), Some(px_http_auth.id.clone()), None).await.unwrap();
        match crate::launch::launch_profile(&p1, true, false).await {
            Ok(out_ha) => {
                let ws_ha = out_ha.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                let l0 = http_auth_proxy.log.lock().unwrap().len();
                let res1 = cdp_set_cookie_and_ls(&ws_ha, &format!("http://live.test:{}", site.port), "httpauth", "ok").await;
                let res2 = cdp_read_site(&ws_ha, &format!("http://live.test:{}", site.port)).await;
                let logs = http_auth_proxy.log.lock().unwrap()[l0..].to_vec();
                let auth_hits = logs.iter().filter(|l| l.starts_with("AUTH-OK ") && l.contains("live.test")).count();
                report.check(
                    res1.is_ok()
                        && res2.as_ref().is_ok_and(|(c, ls)| c.iter().any(|x| x == "srv_httpauth=ok") && ls["ls_httpauth"] == json!("ok"))
                        && auth_hits >= 2,
                    format!("Chromix HTTP-auth via proxy_relay succeeded across 2 requests (keep-alive/reused auth): res1={res1:?} res2={res2:?} auth_hits={auth_hits} logs={logs:?}"),
                );
                let _ = crate::process_kill(p1.clone()).await;
                let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
            }
            Err(e) => {
                report.check(false, format!("Chromix HTTP-auth launch failed: {e}"));
            }
        }

        // Chromix SOCKS5-auth proxy (via CHROMIX_SOCKS5_AUTH):
        let px_socks_auth = crate::proxy_save(ProxyEntry {
            id: String::new(),
            name: "SOCKS5 Auth".into(),
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: socks5_auth_proxy.port,
            username: "u5".into(),
            password: "p5".into(),
            country: String::new(),
            notes: String::new(),
        }, None).await.unwrap();
        crate::profile_bind_proxy(p1.clone(), Some(px_socks_auth.id.clone()), None).await.unwrap();
        match crate::launch::launch_profile(&p1, true, false).await {
            Ok(out_sa) => {
                let ws_sa = out_sa.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                let l0 = socks5_auth_proxy.log.lock().unwrap().len();
                let res = cdp_set_cookie_and_ls(&ws_sa, &format!("http://live.test:{}", site.port), "socksauth", "ok").await;
                let logs = socks5_auth_proxy.log.lock().unwrap()[l0..].to_vec();
                let authed = logs.iter().any(|l| l.contains("SOCKS5-AUTH-OK user=u5") && l.contains("live.test"));
                report.check(res.is_ok() && authed, format!("Chromix SOCKS5-auth via CHROMIX_SOCKS5_AUTH succeeded: res={res:?} logs={logs:?}"));
                let _ = crate::process_kill(p1.clone()).await;
                let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
            }
            Err(e) => {
                report.check(false, format!("Chromix SOCKS5-auth launch failed: {e}"));
            }
        }
        crate::profile_bind_proxy(p1.clone(), Some(px_plain.id.clone()), None).await.unwrap();
        write_qual_report(&report, "chromix-evidence");

        // ---- W4: Local API /start & /stop, standard-CDP automation, protected Profile, data_root move, Trash/restore ----
        report.begin("W4", "Local API /profiles/:id/start & /stop, standard-CDP automation, protected Profile, data_root move, Trash/restore");
        let api_port = harness::free_port();
        let secret = "win-qual-secret-0123456789abcdef".to_string();
        let jwt = crate::api::long_lived_token(&secret).unwrap();
        let api_task = tokio::spawn(crate::api::serve(secret, api_port));
        let auth_hdr = format!("Bearer {jwt}");
        let mut api_ready = false;
        for _ in 0..30 {
            if let Ok((200, _)) = harness::http_call(reqwest::Method::GET, &format!("http://127.0.0.1:{api_port}/health"), &[], None).await {
                api_ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        report.check(api_ready, format!("local API health ready on 127.0.0.1:{api_port}"));

        let (st_start, body_start) = harness::http_call(
            reqwest::Method::POST,
            &format!("http://127.0.0.1:{api_port}/profiles/{p1}/start"),
            &[("Authorization", &auth_hdr)],
            Some(b"{}".to_vec()),
        ).await.unwrap_or((0, Value::Null));
        report.check(st_start == 200 && body_start["pid"].as_u64().is_some(), format!("POST /profiles/:id/start -> {st_start} {body_start}"));

        // Standard-CDP automation flow on the running Chromix profile:
        let ws_api = body_start["cdp_url"].as_str().or_else(|| body_start["ws"].as_str()).map(String::from);
        let ws_attach = ws_api.or_else(|| {
            crate::process::Tracker::shared()
                .cdp(&p1)
                .map(|c| c.web_socket_debugger_url)
        });
        if let Some(ws_u) = ws_attach {
            #[cfg(feature = "automation")]
            {
                let attach_res = crate::cdp::attach(p1.clone(), ws_u, |_| {}).await;
                let nav_res = crate::cdp::page_call(&p1, "Page.navigate", json!({ "url": format!("http://127.0.0.1:{}/", site.port) })).await;
                tokio::time::sleep(Duration::from_millis(400)).await;
                let script_res = crate::cdp::page_call(&p1, "Script.run", json!({ "source": "document.title", "world": "main" })).await;
                let refused_proxy = crate::cdp::page_call(&p1, "Traffic.setProxy", json!({})).await;
                let refused_touch = crate::cdp::page_call(&p1, "Motion.touchTap", json!({ "x": 10, "y": 10 })).await;
                crate::cdp::detach(&p1);
                report.check(
                    attach_res.is_ok() && nav_res.is_ok() && script_res.as_ref().is_ok_and(|v| v["result"] == json!("live")),
                    format!("standard-CDP flow (Page.navigate + Script.run fallback) succeeded: attach={attach_res:?} nav={nav_res:?} script={script_res:?}"),
                );
                report.check(
                    refused_proxy.is_err() && refused_touch.is_err(),
                    format!("unsupported ShardX CDP steps explicitly refused: Traffic.setProxy={:?}, Motion.touchTap={:?}", refused_proxy.err(), refused_touch.err()),
                );
            }
            #[cfg(not(feature = "automation"))]
            {
                let mut cdp = Cdp::connect(&ws_u).await.unwrap();
                let sid = cdp.open(&format!("http://127.0.0.1:{}/", site.port)).await.unwrap();
                let title = cdp.eval(&sid, "document.title", false).await.unwrap_or(Value::Null);
                let traffic_err = cdp.call("Traffic.setProxy", json!({}), Some(&sid)).await;
                report.check(
                    title == json!("live") && traffic_err.is_err(),
                    format!("standard CDP flow verified on Chromix (title={title}); Traffic.setProxy absent={:?} (runner/cdp.rs gated behind automation/nasm)", traffic_err.err()),
                );
            }
        } else {
            report.check(false, "no CDP websocket available for automation check");
        }

        let res_stop = harness::http_call(
            reqwest::Method::POST,
            &format!("http://127.0.0.1:{api_port}/profiles/{p1}/stop"),
            &[("Authorization", &auth_hdr)],
            None,
        ).await;
        let st_stop = res_stop.as_ref().map(|(s, _)| *s).unwrap_or(0);
        let _ = wait_closed_local(&p1, Duration::from_secs(30)).await;
        report.check(st_stop == 200, format!("POST /profiles/:id/stop -> {res_stop:?}"));
        api_task.abort();

        // Protected profile across engines + launch + data_root move + Trash/restore:
        let p2 = create_local_profile("WinQual Protected").await.unwrap();
        let p2_chromix = crate::store::user_data_dir_for(&p2, BrowserEngine::Chromix).unwrap();
        let p2_chrome = crate::store::user_data_dir_for(&p2, BrowserEngine::Chrome).unwrap();
        std::fs::create_dir_all(p2_chromix.join("Default")).unwrap();
        std::fs::create_dir_all(p2_chrome.join("Default")).unwrap();
        std::fs::write(p2_chromix.join("Default/Preferences"), br#"{"cx":1}"#).unwrap();
        std::fs::write(p2_chrome.join("Default/Preferences"), br#"{"gc":1}"#).unwrap();
        crate::profile_protect(p2.clone(), "eight-plus-chars".into()).await.unwrap();
        let sealed_cx = crate::space::local::protect::data_path_for(&p2, BrowserEngine::Chromix).unwrap();
        let sealed_gc = crate::space::local::protect::data_path_for(&p2, BrowserEngine::Chrome).unwrap();
        report.check(
            sealed_cx.is_file() && sealed_gc.is_file() && !p2_chromix.exists() && !p2_chrome.exists(),
            "protect sealed both Chromix and Chrome UDDs and wiped plaintext dirs",
        );

        let wrong_pw = crate::launch::launch_profile_unlocked(&p2, true, false, 0, "", Some("wrong-pw")).await;
        report.check(wrong_pw.is_err(), format!("protected Chromix start refused wrong password: {:?}", wrong_pw.err()));
        let right_pw = crate::launch::launch_profile_unlocked(&p2, true, false, 0, "", Some("eight-plus-chars")).await;
        report.check(right_pw.is_ok(), format!("protected Chromix start unlocked with password: {:?}", right_pw.as_ref().err()));
        let _ = crate::process_kill(p2.clone()).await;
        let _ = wait_closed_local(&p2, Duration::from_secs(30)).await;
        report.check(!p2_chromix.exists() && sealed_cx.is_file(), "protected Chromix UDD re-sealed on Stop");

        // data_root move via migrate::run_with:
        let moved_root = out.join("moved-data-root");
        let moved_n = crate::migrate::run_with(&moved_root, &|_| {});
        report.check(
            moved_n.is_ok()
                && moved_root.join("user-data-chromix").join(&p1).is_dir()
                && moved_root.join("user-data-chrome").join(&p1).is_dir()
                && moved_root.join("protected").join(format!("{p2}.chromix.data")).is_file(),
            format!("data_root move preserved Chromix, Chrome, and protected dirs: {moved_n:?}"),
        );

        // Trash/restore across both Engine data dirs on P1:
        let p1_cx_marker = crate::store::user_data_dir_for(&p1, BrowserEngine::Chromix).unwrap().join("Default/Preferences");
        let p1_gc_marker = crate::store::user_data_dir_for(&p1, BrowserEngine::Chrome).unwrap().join("Default/Preferences");
        let had_cx = p1_cx_marker.is_file();
        let had_gc = p1_gc_marker.is_file();
        crate::profile_delete(p1.clone(), None).await.unwrap();
        let trashed = crate::trash_list().unwrap();
        report.check(
            trashed.iter().any(|t| t.id == p1) && !p1_cx_marker.exists() && !p1_gc_marker.exists(),
            "profile_delete moved P1 to Trash and removed both Engine UDDs",
        );
        crate::trash_restore(p1.clone(), None).unwrap();
        report.check(
            (!had_cx || p1_cx_marker.is_file()) && (!had_gc || p1_gc_marker.is_file()),
            format!("trash_restore restored both Chromix (had={had_cx}, now={}) and Chrome (had={had_gc}, now={}) UDDs", p1_cx_marker.is_file(), p1_gc_marker.is_file()),
        );
        write_qual_report(&report, "chromix-evidence");

        // ---- W5: Verified-copy ShardX 158 -> Chromix 157 migration, failure recovery & rollback ----
        report.begin("W5", "Verified-copy ShardX 158 -> Chromix 157 migration (cookies, logins, storage, extension, protected), failure recovery, rollback");
        let p3 = create_local_profile("WinQual ShardX158").await.unwrap();
        let p3_sx = crate::store::user_data_dir_for(&p3, BrowserEngine::ShardX).unwrap();
        std::fs::create_dir_all(p3_sx.join("Default/Local Storage/leveldb")).unwrap();
        std::fs::create_dir_all(p3_sx.join("Default/Extensions/liveext/1.0")).unwrap();
        std::fs::write(p3_sx.join("Default/Preferences"), br#"{"profile":{"name":"sx158"}}"#).unwrap();
        std::fs::write(p3_sx.join("Default/Local Storage/leveldb/000003.log"), b"ls158").unwrap();
        std::fs::write(p3_sx.join("Default/Extensions/liveext/1.0/manifest.json"), b"{}").unwrap();
        crate::space::local::cookies::import(&p3_sx, &[Cookie {
            domain: "127.0.0.1".into(),
            name: "srv_mig".into(),
            value: "from158".into(),
            path: "/".into(),
            expires: Some(4_000_000_000.0),
            secure: false,
            http_only: true,
            same_site: Some("Lax".into()),
        }]).unwrap();
        // Bump Cookies schema to v25 to force real logical cookie re-import fallback (158 -> 157).
        {
            let conn = rusqlite::Connection::open(p3_sx.join("Default/Cookies")).unwrap();
            conn.execute("UPDATE meta SET value = '25' WHERE key = 'version'", []).unwrap();
            conn.execute("UPDATE meta SET value = '25' WHERE key = 'last_compatible_version'", []).unwrap();
        }
        // Seed Login Data + History with 158 bumped last_compatible_version.
        {
            let lconn = rusqlite::Connection::open(p3_sx.join("Default/Login Data")).unwrap();
            lconn.execute_batch(
                "CREATE TABLE logins (id INTEGER PRIMARY KEY, origin_url TEXT, username_value TEXT, password_value BLOB);\
                 INSERT INTO logins VALUES (1, 'https://example.test', 'alice', X'763130');\
                 CREATE TABLE meta (key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR);\
                 INSERT INTO meta VALUES ('version', '42'), ('last_compatible_version', '42');"
            ).unwrap();
            let hconn = rusqlite::Connection::open(p3_sx.join("Default/History")).unwrap();
            hconn.execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT);\
                 INSERT INTO urls VALUES (1, 'https://example.test/');\
                 CREATE TABLE meta (key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR);\
                 INSERT INTO meta VALUES ('version', '70'), ('last_compatible_version', '70');"
            ).unwrap();
        }

        // Launch P3 on real Chromix 157: triggers verified-copy migration and opens migrated cookies in real browser!
        set_engine(Some(BrowserEngine::Chromix), None, None).await.unwrap();
        match crate::launch::launch_profile(&p3, true, false).await {
            Ok(out3) => {
                let ws3 = out3.cdp.as_ref().map(|c| c.web_socket_debugger_url.clone()).unwrap_or_default();
                let (cookies3, _) = cdp_read_site(&ws3, &format!("http://127.0.0.1:{}", site.port)).await.unwrap_or_default();
                let _ = crate::process_kill(p3.clone()).await;
                let _ = wait_closed_local(&p3, Duration::from_secs(30)).await;
                let p3_cx = crate::store::user_data_dir_for(&p3, BrowserEngine::Chromix).unwrap();
                report.check(
                    cookies3.iter().any(|c| c == "srv_mig=from158"),
                    format!("real Chromix 157 loaded migrated ShardX 158 cookie: {cookies3:?}"),
                );
                report.check(
                    p3_cx.join(crate::profile_migration::RECEIPT_FILE).is_file()
                        && p3_cx.join("Default/Extensions/liveext/1.0/manifest.json").is_file()
                        && p3_sx.join("Default/Cookies").is_file(),
                    "migration receipt & extensions present in Chromix UDD; original ShardX UDD untouched",
                );
            }
            Err(e) => {
                report.check(false, format!("Chromix launch of ShardX 158 fixture failed: {e}"));
            }
        }

        // Protected ShardX 158 -> Chromix 157 migration:
        let p4 = create_local_profile("WinQual Prot158").await.unwrap();
        let p4_sx = crate::store::user_data_dir_for(&p4, BrowserEngine::ShardX).unwrap();
        std::fs::create_dir_all(p4_sx.join("Default")).unwrap();
        crate::space::local::cookies::import(&p4_sx, &[Cookie {
            domain: "127.0.0.1".into(),
            name: "srv_prot".into(),
            value: "p158".into(),
            path: "/".into(),
            expires: Some(4_000_000_000.0),
            secure: false,
            http_only: false,
            same_site: None,
        }]).unwrap();
        crate::profile_protect(p4.clone(), "eight-plus-chars".into()).await.unwrap();
        crate::profile_migration::ensure_chromix_migrated(&p4, Some("eight-plus-chars")).unwrap();
        report.check(
            crate::space::local::protect::data_path_for(&p4, BrowserEngine::ShardX).unwrap().is_file()
                && crate::space::local::protect::data_path_for(&p4, BrowserEngine::Chromix).unwrap().is_file(),
            "protected ShardX fixture migrated to protected/<id>.chromix.data with .data intact",
        );

        // Corrupt ShardX SQLite failure recovery:
        let p5 = create_local_profile("WinQual Corrupt158").await.unwrap();
        let p5_sx = crate::store::user_data_dir_for(&p5, BrowserEngine::ShardX).unwrap();
        std::fs::create_dir_all(p5_sx.join("Default")).unwrap();
        std::fs::write(p5_sx.join("Default/History"), b"corrupt-sqlite").unwrap();
        let fail_mig = crate::launch::launch_profile(&p5, true, false).await;
        report.check(
            fail_mig.is_err()
                && !crate::store::user_data_dir_for(&p5, BrowserEngine::Chromix).unwrap().exists()
                && p5_sx.join("Default/History").is_file(),
            format!("corrupt migration refused cleanly without creating Chromix UDD: {:?}", fail_mig.err()),
        );

        // Rollback verification on P3: clear engine selection back to default (ShardX), confirm ShardX and Chromix dirs remain separate.
        set_engine(None, None, None).await.unwrap();
        let p3_cx = crate::store::user_data_dir_for(&p3, BrowserEngine::Chromix).unwrap();
        let p3_sx_conn = rusqlite::Connection::open_with_flags(
            p3_sx.join("Default/Cookies"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        ).unwrap();
        let sx_ver: String = p3_sx_conn.query_row("SELECT value FROM meta WHERE key='version'", [], |r| r.get(0)).unwrap();
        report.check(
            sx_ver == "25" && p3_cx.is_dir(),
            format!("rollback keeps original ShardX v{sx_ver} store intact and leaves Chromix dir separate"),
        );
        write_qual_report(&report, "chromix-evidence");

        // ---- W6: Two-client team-server Sync & team handoff + FORMAT==1 426 rejection + abort recovery ----
        report.begin("W6", "Two-client team-server Chromix Sync & team handoff + FORMAT==1 426 rejection + abort recovery");
        let _ = std::fs::remove_dir_all(out.join("w6-server-data"));
        let _ = std::fs::remove_dir_all(out.join("w6-devices"));
        let logs = out.join("w6-logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut srv = Server {
            bin: server_bin,
            data: out.join("w6-server-data"),
            port: harness::free_port(),
            log: logs.join("server.log"),
            child: None,
            env: Vec::new(),
        };
        let invite = srv.start().await.ok().flatten().unwrap_or_default();
        if invite.is_empty() {
            report.check(false, "team-server failed to start or emit admin invite");
            write_qual_report(&report, "chromix-evidence");
            return report;
        }
        let srv_url = srv.url();
        let admin_tok = split_invite(&invite).map(|(_, t)| t).unwrap_or_default();
        let learn = crate::space::client::TeamClient::new(&srv_url, &admin_tok, "win-qual").unwrap();
        learn.call(crate::space::client::Method::GET, "/health", None).await.unwrap();
        let key = learn.server_key().unwrap();

        let how = harness::Spawn { engine: &chromix_exe, fp: &fp_path, logs: &logs };
        let mut admin = Dev::spawn("Admin", "w6-admin", out.join("w6-devices/admin"), &how).await.unwrap();
        let mut dev_a = Dev::spawn("Device A", "w6-a", out.join("w6-devices/a"), &how).await.unwrap();
        let mut dev_b = Dev::spawn("Device B", "w6-b", out.join("w6-devices/b"), &how).await.unwrap();

        admin.call("join", json!({ "invite": invite })).await.unwrap();
        admin.call("admin_folder_create", json!({ "name": "Qual" })).await.unwrap();
        let ma = admin.call("admin_member_create", json!({ "name": "Member A" })).await.unwrap();
        let mb = admin.call("admin_member_create", json!({ "name": "Member B" })).await.unwrap();
        let id_a = ma["member"]["id"].as_str().unwrap().to_string();
        let id_b = mb["member"]["id"].as_str().unwrap().to_string();
        admin.call("admin_set_grants", json!({ "member": id_a, "grants": grant(team_scope(), &["see", "create", "edit", "start", "cookies"]) })).await.unwrap();
        admin.call("admin_set_grants", json!({ "member": id_b, "grants": grant(team_scope(), &["see", "start", "cookies"]) })).await.unwrap();
        let inv_a = ma["invite"].as_str().unwrap().to_string();
        let inv_b = mb["invite"].as_str().unwrap().to_string();
        let tok_a = split_invite(&inv_a).map(|(_, t)| t).unwrap();
        let tok_b = split_invite(&inv_b).map(|(_, t)| t).unwrap();
        let st_a = dev_a.call("join", json!({ "invite": inv_a })).await.unwrap();
        dev_b.call("join", json!({ "invite": inv_b })).await.unwrap();
        let team_id = st_a["space"]["team_id"].as_str().unwrap().to_string();

        // Team handoff on Chromix: A opens PT -> sets cookie -> closes -> B opens PT and sees cookie.
        let pt_row = dev_a.call("create_profile", json!({ "name": "W6 Team Chromix", "folder": "Qual" })).await.unwrap();
        let pt = pt_row["id"].as_str().unwrap().to_string();
        let la = dev_a.call("launch", json!({ "id": pt })).await.unwrap();
        let wsa = la["ws"].as_str().unwrap().to_string();
        cdp_set_cookie_and_ls(&wsa, &format!("http://127.0.0.1:{}", site.port), "w6team", "fromA").await.unwrap();
        dev_a.call("stop", json!({ "id": pt })).await.unwrap();

        let client_a = crate::space::client::TeamClient::held_to(&srv_url, &tok_a, &dev_a.device_id, &key);
        let (_, prow_raw) = client_a.raw(crate::space::client::Method::GET, &format!("/profiles/{pt}"), None).await.unwrap();
        let prow: Value = serde_json::from_slice(&prow_raw).unwrap();
        report.check(prow["session_rev"] == json!(1), format!("team Chromix upload bumped session_rev to 1: {prow}"));

        // Legacy FORMAT == 1 client rejection (426 Upgrade Required) on /lease and /session:
        let legacy_client = crate::space::client::TeamClient::held_to(&srv_url, &tok_b, "legacy-device", &key);
        let legacy_req = |method: &str, path: &str, body: Option<&str>, fmt_hdr: Option<&str>| {
            let cli = &legacy_client;
            let host_port = format!("127.0.0.1:{}", srv.port);
            let tok = tok_b.clone();
            let method = method.to_string();
            let path = path.to_string();
            let body = body.map(str::to_string);
            let fmt_hdr = fmt_hdr.map(str::to_string);
            async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut s = cli.wire_stream().await.map_err(|e| e.to_string())?;
                let b = body.unwrap_or_default();
                let mut req = format!(
                    "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: Bearer {tok}\r\nX-Device-Id: legacy-device\r\n"
                );
                if let Some(f) = fmt_hdr {
                    req.push_str(&format!("X-ShardBrowser-Session-Formats: {f}\r\n"));
                }
                if !b.is_empty() {
                    req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
                }
                req.push_str("Connection: close\r\n\r\n");
                req.push_str(&b);
                s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
                let mut out = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out)).await;
                let text = String::from_utf8_lossy(&out).to_string();
                Ok::<String, String>(text)
            }
        };
        let legacy_lease = legacy_req("POST", &format!("/profiles/{pt}/lease"), Some(r#"{"device_name":"Old Mac"}"#), Some("1")).await.unwrap_or_default();
        let legacy_get = legacy_req("GET", &format!("/profiles/{pt}/session"), None, Some("1")).await.unwrap_or_default();
        let legacy_no_hdr = legacy_req("POST", &format!("/profiles/{pt}/lease"), Some(r#"{"device_name":"Old Mac"}"#), None).await.unwrap_or_default();
        let is_426 = |resp: &str| resp.lines().next().is_some_and(|l| l.contains("426")) && resp.contains("Chromix");
        report.check(
            is_426(&legacy_lease) && is_426(&legacy_get) && is_426(&legacy_no_hdr),
            format!(
                "FORMAT == 1 legacy requests rejected with 426: lease={:?} get={:?} no_hdr={:?}",
                legacy_lease.lines().next(),
                legacy_get.lines().next(),
                legacy_no_hdr.lines().next()
            ),
        );

        // Device A refuses to launch team profile PT on Google Chrome, then launches Chromix:
        dev_a.call("set_engine", json!({ "engine": "chrome" })).await.unwrap();
        let r_team_chrome = dev_a.call("launch", json!({ "id": pt })).await;
        report.check(
            r_team_chrome.as_ref().is_err_and(|e| e.contains("team profiles")),
            format!("Chrome refused team profile launch: {:?}", r_team_chrome.err()),
        );
        dev_a.call("set_engine", json!({ "engine": "chromix" })).await.unwrap();

        // Device B opens PT on Chromix and sees A's cookie & localStorage:
        let lb = dev_b.call("launch", json!({ "id": pt })).await.unwrap();
        let wsb = lb["ws"].as_str().unwrap().to_string();
        let read_b = cdp_read_site(&wsb, &format!("http://127.0.0.1:{}", site.port)).await;
        dev_b.call("stop", json!({ "id": pt })).await.unwrap();
        report.check(
            read_b.as_ref().is_ok_and(|(bcookies, bls)| bcookies.iter().any(|c| c == "srv_w6team=fromA") && bls["ls_w6team"] == json!("fromA")),
            format!("Device B Chromix resumed Device A team session: {read_b:?}"),
        );

        // Personal Sync handoff on Chromix:
        dev_a.call("switch", json!({ "team": "" })).await.unwrap();
        dev_b.call("switch", json!({ "team": "" })).await.unwrap();
        dev_a.call("sync_connect", json!({ "team": team_id })).await.unwrap();
        let sp_row = dev_a.call("create_profile", json!({ "name": "W6 Sync Chromix", "folder": "" })).await.unwrap();
        let sp = sp_row["id"].as_str().unwrap().to_string();
        dev_a.call("sync_set", json!({ "ids": [sp.clone()], "on": true })).await.unwrap();
        dev_a.call("sync_now", json!({})).await.unwrap();
        let sync_inv = dev_a.call("sync_invite", json!({})).await.unwrap();
        dev_b.call("sync_connect", json!({ "invite": sync_inv })).await.unwrap();
        dev_b.call("sync_now", json!({})).await.unwrap();

        let lsa = dev_a.call("launch", json!({ "id": sp })).await.unwrap();
        let wssa = lsa["ws"].as_str().unwrap().to_string();
        cdp_set_cookie_and_ls(&wssa, &format!("http://127.0.0.1:{}", site.port), "w6sync", "syncA").await.unwrap();
        dev_a.call("stop", json!({ "id": sp })).await.unwrap();

        dev_a.call("set_engine", json!({ "engine": "chrome" })).await.unwrap();
        let r_sync_chrome = dev_a.call("launch", json!({ "id": sp })).await;
        report.check(
            r_sync_chrome.as_ref().is_err_and(|e| e.contains("synced personal profiles")),
            format!("Chrome refused synced personal profile launch: {:?}", r_sync_chrome.err()),
        );
        dev_a.call("set_engine", json!({ "engine": "chromix" })).await.unwrap();

        let lsb = dev_b.call("launch", json!({ "id": sp })).await.unwrap();
        let wssb = lsb["ws"].as_str().unwrap().to_string();
        let read_sb = cdp_read_site(&wssb, &format!("http://127.0.0.1:{}", site.port)).await;
        dev_b.call("stop", json!({ "id": sp })).await.unwrap();
        report.check(
            read_sb.as_ref().is_ok_and(|(scookies, sls)| scookies.iter().any(|c| c == "srv_w6sync=syncA") && sls["ls_w6sync"] == json!("syncA")),
            format!("Personal Sync Chromix handoff A -> B succeeded: {read_sb:?}"),
        );

        // Abort/recovery check: switch back to team space, upload a format=1 ShardX session containing a corrupt History DB on PT_ABORT,
        // have Device B attempt Chromix launch, verify migration aborts cleanly, releases the lease, and keeps rev=1 untouched.
        dev_a.call("switch", json!({ "team": team_id })).await.unwrap();
        dev_b.call("switch", json!({ "team": team_id })).await.unwrap();
        dev_a.call("set_engine", json!({ "engine": "shardx" })).await.unwrap();
        let pt_abort_row = dev_a.call("create_profile", json!({ "name": "W6 Abort Recovery", "folder": "Qual" })).await.unwrap();
        dev_a.call("set_engine", json!({ "engine": "chromix" })).await.unwrap();
        let pt_abort = pt_abort_row["id"].as_str().unwrap().to_string();
        let mut corrupt_zip_bytes = Vec::new();
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut corrupt_zip_bytes));
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            z.start_file("manifest.json", o).unwrap();
            z.write_all(br#"{"format":1,"os":"windows","made_at":1,"launcher":"0.1.0"}"#).unwrap();
            z.start_file("udd/Default/History", o).unwrap();
            z.write_all(b"corrupt-sqlite-archive").unwrap();
            z.finish().unwrap();
        }
        let legacy_a = crate::space::client::TeamClient::held_to(&srv_url, &tok_a, "seed-158-dev", &key);
        let lease_res = legacy_a.call(crate::space::client::Method::POST, &format!("/profiles/{pt_abort}/lease"), Some(&json!({"device_name":"Seed158"}))).await;
        let put_res = legacy_a.raw(crate::space::client::Method::PUT, &format!("/profiles/{pt_abort}/session?base_session_rev=0"), Some(corrupt_zip_bytes)).await;
        let del_res = legacy_a.call(crate::space::client::Method::DELETE, &format!("/profiles/{pt_abort}/lease"), None).await;
        assert!(
            lease_res.is_ok()
                && put_res.as_ref().is_ok_and(|(st, _)| *st == 200)
                && del_res.is_ok(),
            "seed corrupt session failed: lease={lease_res:?} put={put_res:?} del={del_res:?}"
        );
        for attempt in 0..25 {
            let rows = dev_b.call("profiles", json!({})).await.unwrap_or(Value::Null);
            let found = rows.as_array().is_some_and(|arr| arr.iter().any(|r| r["id"] == json!(pt_abort)));
            if found {
                break;
            }
            if attempt == 10 {
                let _ = dev_b.call("switch", json!({ "team": team_id })).await;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let abort_launch = dev_b.call("launch", json!({ "id": pt_abort })).await;
        let abort_err = abort_launch.as_ref().err().cloned().unwrap_or_default();
        let (_, abort_row_raw) = client_a.raw(crate::space::client::Method::GET, &format!("/profiles/{pt_abort}"), None).await.unwrap();
        let abort_row: Value = serde_json::from_slice(&abort_row_raw).unwrap();
        report.check(
            abort_launch.is_err()
                && (abort_err.contains("History") || abort_err.contains("database") || abort_err.contains("SQLite"))
                && abort_row["session_rev"] == json!(1)
                && abort_row["open_on"].is_null(),
            format!("failed conversion aborted launch ({abort_err}), freed lease, and preserved server session_rev={} open_on={}", abort_row["session_rev"], abort_row["open_on"]),
        );

        dev_b.exit().await;
        dev_a.exit().await;
        admin.exit().await;
        srv.stop().await;
        write_qual_report(&report, "chromix-evidence");
        report
    }
}

#[test]
#[ignore = "live: Windows x64 Chromix + Chrome qualification (needs SHARDX_LIVE_SERVER and SHARDX_ENGINE)"]
fn chromix_qualification() {
    let (Ok(server_bin), Ok(engine)) = (std::env::var(ENV_SERVER), std::env::var(ENV_ENGINE)) else {
        eprintln!("chromix_qualification: set {ENV_SERVER} and {ENV_ENGINE} to run it");
        return;
    };
    let chromix_exe = engine_binary(Path::new(&engine));
    assert!(chromix_exe.is_file(), "no Chromix binary at {}", chromix_exe.display());
    let chromix_zip = std::env::var(ENV_CHROMIX_ZIP)
        .map(PathBuf::from)
        .expect("chromix_qualification requires SHARDX_CHROMIX_ZIP pointing to chromix-win-x64.zip");
    assert!(chromix_zip.is_file(), "no Chromix archive at {}", chromix_zip.display());

    let root = crate::store::test_root("win-chromix-qual");
    let out = std::env::var(ENV_OUT)
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.path.join("out"));
    std::fs::create_dir_all(&out).unwrap();
    let config = root.path.join("config");
    let data = root.path.join("data");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&data).unwrap();

    let on_start = {
        let config = config.clone();
        move || {
            crate::store::set_test_config(Some(config.clone()));
        }
    };
    on_start();
    crate::store::set_data_root(Some(data));
    // Clear any caller-provided SHARDX_ENGINE before spawning multi-threaded Tokio workers.
    std::env::remove_var(ENV_ENGINE);

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .on_thread_start(on_start)
        .build()
        .unwrap();
    let report = rt.block_on(win_qual::run_all(
        out.clone(),
        chromix_exe,
        chromix_zip,
        PathBuf::from(server_bin),
    ));
    drop(rt);
    kill_leftovers(&out);
    kill_leftovers(&root.path);

    eprintln!("[live] chromix qualification report: {}", out.join("chromix-evidence.md").display());
    let failed: Vec<_> = report.rows.iter().filter(|r| !r.pass).map(|r| format!("{}: {:?}", r.id, r.checks)).collect();
    assert!(failed.is_empty(), "chromix_qualification failures:\n{}", failed.join("\n"));
}
