//! Password-protected profiles (#127): locking a profile, opening it for one start, sealing it after.
//! A locked profile's file keeps its name readable and the rest in one sealed block; its browser
//! data is a sealed archive while closed, and `user-data/<id>` exists only while it runs.

use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::profile::{self, StoredMeta, StoredProfile};
use super::seal::{self, DataKey};
use crate::engine::BrowserEngine;
use crate::store;

pub const PASSWORD_REQUIRED: &str = "this profile is protected by a password";
pub const TOO_SHORT: &str = "the password is too short";
pub const CLOSE_FIRST: &str = "close the profile first";
pub const NOT_FOR_PROTECTED: &str = "not available for a password-protected profile";
const MIN_LEN: usize = 8;
/// The config key of the sealed block; `name` beside it stays readable.
const SEALED: &str = "sealed";

/// What the lock hides: the fingerprint, the proxy binding, and the rest that names the device.
#[derive(Serialize, Deserialize, Default)]
struct Secret {
    config: serde_json::Map<String, serde_json::Value>,
    proxy_id: Option<String>,
    inline_proxy: Option<super::proxy::ProxyEntry>,
    gpu_preset_id: Option<String>,
    extensions: Vec<String>,
    screen_custom: bool,
    android_media: bool,
}

fn is_stored_protected(stored: &StoredProfile) -> bool {
    stored.meta.lock.is_some()
}

pub(crate) fn is_protected(id: &str) -> Result<bool> {
    Ok(profile::load_raw(id)?.meta.lock.is_some())
}

/// Does `stored` carry anything a locked profile must not keep readable?
pub(in crate::space) fn shows_secrets(stored: &StoredProfile) -> bool {
    let m = &stored.meta;
    stored.config.keys().any(|k| k != "name" && k != SEALED)
        || m.proxy_id.is_some()
        || m.inline_proxy.is_some()
        || m.gpu_preset_id.is_some()
        || !m.extensions.is_empty()
        || m.screen_custom
        || m.android_media
}

pub(crate) fn data_path_for(id: &str, engine: BrowserEngine) -> Result<PathBuf> {
    store::validate_profile_id(id)?;
    let name = match engine {
        BrowserEngine::Chromix => format!("{id}.chromix.data"),
        BrowserEngine::Chrome => format!("{id}.chrome.data"),
    };
    Ok(store::protected_dir()?.join(name))
}

pub(crate) fn legacy_data_path(id: &str) -> Result<PathBuf> {
    store::validate_profile_id(id)?;
    Ok(store::protected_dir()?.join(format!("{id}.data")))
}

#[cfg(test)]
pub(in crate::space) fn data_path(id: &str) -> Result<PathBuf> {
    data_path_for(id, BrowserEngine::Chromix)
}

fn udd_of_for(id: &str, engine: BrowserEngine) -> Result<PathBuf> {
    store::user_data_dir_path_for(id, engine)
}

#[cfg(test)]
fn udd_of(id: &str) -> Result<PathBuf> {
    udd_of_for(id, BrowserEngine::Chromix)
}

fn check_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_LEN {
        bail!(TOO_SHORT);
    }
    Ok(())
}

/// Refused while the browser runs: its files are open, and sealing them would catch them half-written.
fn check_closed(id: &str) -> Result<()> {
    let tracker = crate::process::Tracker::shared();
    if tracker.is_running(id)
        || tracker.is_sealing(id)
        || crate::launch::is_starting(id)
        || crate::launch::any_engine_lock_is_live(id)
    {
        bail!(CLOSE_FIRST);
    }
    Ok(())
}

/// The file's form of `full`: the name readable, the rest sealed under `key`.
fn stub_of(full: &StoredProfile, key: &DataKey, lock: &seal::Lock) -> Result<StoredProfile> {
    let mut config = full.config.clone();
    let name = config.remove("name");
    let secret = Secret {
        config,
        proxy_id: full.meta.proxy_id.clone(),
        inline_proxy: full.meta.inline_proxy.clone(),
        gpu_preset_id: full.meta.gpu_preset_id.clone(),
        extensions: full.meta.extensions.clone(),
        screen_custom: full.meta.screen_custom,
        android_media: full.meta.android_media,
    };
    let blob = seal::seal_blob(&full.meta.id, key, "profile", &serde_json::to_vec(&secret)?)?;
    let meta = StoredMeta {
        proxy_id: None,
        inline_proxy: None,
        gpu_preset_id: None,
        extensions: Vec::new(),
        screen_custom: false,
        android_media: false,
        lock: Some(lock.clone()),
        ..full.meta.clone()
    };
    let mut out = serde_json::Map::new();
    if let Some(n) = name {
        out.insert("name".into(), n);
    }
    out.insert(SEALED.into(), blob.into());
    Ok(StoredProfile { meta, config: out })
}

/// `stub` opened with `key`: the profile as it was before it was locked, its lock still on it.
fn full_of(stub: &StoredProfile, key: &DataKey) -> Result<StoredProfile> {
    let blob = stub.config.get(SEALED).and_then(|v| v.as_str()).context("profile has no sealed part")?;
    let secret: Secret = serde_json::from_slice(&seal::open_blob(&stub.meta.id, key, "profile", blob)?)?;
    let mut config = secret.config;
    if let Some(n) = stub.config.get("name") {
        config.insert("name".into(), n.clone());
    }
    let meta = StoredMeta {
        proxy_id: secret.proxy_id,
        inline_proxy: secret.inline_proxy,
        gpu_preset_id: secret.gpu_preset_id,
        extensions: secret.extensions,
        screen_custom: secret.screen_custom,
        android_media: secret.android_media,
        ..stub.meta.clone()
    };
    Ok(StoredProfile { meta, config })
}

/// The profile `id` opened with `password`, and the key that seals it again.
pub(crate) fn unlock(id: &str, password: &str) -> Result<(StoredProfile, DataKey)> {
    let stub = profile::load_raw(id)?;
    let lock = stub.meta.lock.clone().context("profile is not protected")?;
    let key = seal::unlock(id, &lock, password)?;
    Ok((full_of(&stub, &key)?, key))
}

/// Lock profile `id` under `password`: data first, then the file, then the plaintext goes.
pub(crate) fn protect(id: &str, password: &str) -> Result<()> {
    check_password(password)?;
    check_closed(id)?;
    let _guard = profile::file_lock();
    let full = profile::load_raw(id)?;
    if is_stored_protected(&full) {
        bail!("this profile is already protected");
    }
    if full.meta.temporary {
        bail!(NOT_FOR_PROTECTED);
    }
    let (lock, key) = seal::new_lock(id, password)?;
    let mut sealed_paths = Vec::new();
    let mut targets: Vec<(PathBuf, PathBuf)> = BrowserEngine::ALL
        .iter()
        .map(|&engine| Ok((udd_of_for(id, engine)?, data_path_for(id, engine)?)))
        .collect::<Result<_>>()?;
    targets.push((store::legacy_user_data_dir_path(id)?, legacy_data_path(id)?));
    for (udd, dst) in &targets {
        if udd.exists() {
            if let Err(e) = seal::seal_dir(udd, dst, id, &key) {
                for p in sealed_paths {
                    let _ = fs::remove_file(p);
                }
                return Err(e);
            }
            sealed_paths.push(dst.clone());
        }
    }
    if let Err(e) = profile::write_raw(&stub_of(&full, &key, &lock)?) {
        for p in sealed_paths {
            let _ = fs::remove_file(p);
        }
        return Err(e);
    }
    for (udd, _) in &targets {
        if let Err(e) = wipe(udd) {
            eprintln!("[launcher] {id}: failed to wipe plaintext {} after protect: {e:#}", udd.display());
        }
    }
    Ok(())
}

/// Take the lock off profile `id`: its data back in `user-data*`, its file readable again.
pub(in crate::space) fn unprotect(id: &str, password: &str) -> Result<()> {
    check_closed(id)?;
    let (mut full, key) = unlock(id, password)?;
    let _guard = profile::file_lock();
    check_closed(id)?;
    let mut unsealed_paths = Vec::new();
    let mut opened_udds = Vec::new();
    for engine in BrowserEngine::ALL {
        let sealed = data_path_for(id, engine)?;
        if sealed.exists() {
            let udd_existed = udd_of_for(id, engine).is_ok_and(|u| u.exists());
            match open_data_for(id, &key, engine) {
                Ok(udd) => {
                    if !udd_existed {
                        opened_udds.push(udd);
                    }
                    unsealed_paths.push(sealed);
                }
                Err(e) => {
                    for u in opened_udds {
                        let _ = fs::remove_dir_all(u);
                    }
                    return Err(e);
                }
            }
        }
    }
    let legacy_sealed = legacy_data_path(id)?;
    if legacy_sealed.exists() {
        let legacy_udd = store::legacy_user_data_dir(id)?;
        let is_empty = legacy_udd.is_dir()
            && fs::read_dir(&legacy_udd)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(false);
        if !legacy_udd.exists() || is_empty {
            if is_empty {
                fs::remove_dir(&legacy_udd)?;
            }
            let tmp = legacy_udd.with_file_name(format!("{id}.opening"));
            let _ = fs::remove_dir_all(&tmp);
            let res = (|| -> Result<()> {
                seal::open_dir(&legacy_sealed, &tmp, id, &key)?;
                fs::rename(&tmp, &legacy_udd)?;
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_dir_all(&tmp);
                for u in opened_udds {
                    let _ = fs::remove_dir_all(u);
                }
                return res;
            }
            opened_udds.push(legacy_udd);
        }
        unsealed_paths.push(legacy_sealed);
    }
    full.meta.lock = None;
    if let Err(e) = profile::write_raw(&full) {
        for u in opened_udds {
            let _ = fs::remove_dir_all(u);
        }
        return Err(e);
    }
    for sealed in unsealed_paths {
        let _ = fs::remove_file(sealed);
    }
    Ok(())
}

/// The same data key under `new`: nothing else is sealed again.
pub(in crate::space) fn change_password(id: &str, old: &str, new: &str) -> Result<()> {
    check_password(new)?;
    let (_, key) = unlock(id, old)?;
    let _guard = profile::file_lock();
    let mut stub = profile::load_raw(id)?;
    stub.meta.lock = Some(seal::wrap(id, &key, new)?);
    profile::write_raw(&stub)
}

/// Seal an edited `full` again; what others own in the file (pin, folder, counters) is carried over.
pub(in crate::space) fn save_full(full: &StoredProfile, key: &DataKey) -> Result<()> {
    let _guard = profile::file_lock();
    let existing = profile::load_raw(&full.meta.id)?;
    let lock = existing.meta.lock.clone().context("profile is not protected")?;
    let mut next = full.clone();
    next.meta.pinned = existing.meta.pinned;
    next.meta.folder = existing.meta.folder.clone();
    next.meta.created_at = existing.meta.created_at.clone();
    next.meta.last_launched_at = existing.meta.last_launched_at.clone();
    next.meta.total_runtime_ms = existing.meta.total_runtime_ms;
    let before = full_of(&existing, key)?;
    next.meta.rev = if before.config == next.config && before.meta.proxy_id == next.meta.proxy_id {
        existing.meta.rev
    } else {
        existing.meta.rev.wrapping_add(1)
    };
    profile::write_raw(&stub_of(&next, key, &lock)?)
}

/// The browser data of `id` for `engine`, opened for a start. A non-empty folder already there is
/// what a crash left while it ran, newer than the archive, and is used as it is; an empty
/// placeholder directory does not suppress unpacking `sealed`.
pub(crate) fn open_data_for(id: &str, key: &DataKey, engine: BrowserEngine) -> Result<PathBuf> {
    let udd = udd_of_for(id, engine)?;
    let is_empty = udd.is_dir()
        && fs::read_dir(&udd)
            .map(|mut rd| rd.next().is_none())
            .unwrap_or(false);
    if !udd.exists() || is_empty {
        let sealed = data_path_for(id, engine)?;
        if sealed.exists() {
            if is_empty {
                fs::remove_dir(&udd)
                    .with_context(|| format!("remove empty {}", udd.display()))?;
            }
            let tmp = store::user_data_root_for(engine)?.join(format!("{id}.opening"));
            let _ = fs::remove_dir_all(&tmp);
            let res = (|| -> Result<()> {
                seal::open_dir(&sealed, &tmp, id, key)?;
                fs::rename(&tmp, &udd).with_context(|| format!("place {}", udd.display()))?;
                Ok(())
            })();
            if res.is_err() {
                let _ = fs::remove_dir_all(&tmp);
            }
            res?;
        } else if !udd.exists() {
            fs::create_dir_all(&udd)?;
        }
    }
    Ok(udd)
}

#[cfg(test)]
pub(in crate::space) fn open_data(id: &str, key: &DataKey) -> Result<PathBuf> {
    open_data_for(id, key, BrowserEngine::Chromix)
}

/// Seal the browser data of `id` for `engine` again and remove the plaintext; kept as it is if sealing fails.
pub(crate) fn seal_data_for(id: &str, key: &DataKey, engine: BrowserEngine) -> Result<()> {
    let udd = udd_of_for(id, engine)?;
    if !udd.exists() {
        return Ok(());
    }
    seal::seal_dir(&udd, &data_path_for(id, engine)?, id, key)?;
    wipe(&udd)?;
    Ok(())
}

#[cfg(test)]
pub(in crate::space) fn seal_data(id: &str, key: &DataKey) -> Result<()> {
    seal_data_for(id, key, BrowserEngine::Chromix)
}

/// Profiles left open by a crash: their plaintext is still on disk until the next unlock.
pub(in crate::space) fn left_open() -> Vec<String> {
    let Ok(dir) = store::profiles_dir() else { return Vec::new() };
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().into_owned()))
        .filter(|id| {
            profile::load_raw(id).is_ok_and(|p| is_stored_protected(&p))
                && (BrowserEngine::ALL.iter().any(|&e| udd_of_for(id, e).is_ok_and(|u| u.exists()))
                    || store::legacy_user_data_dir_path(id).is_ok_and(|u| u.exists()))
                && !crate::process::Tracker::shared().is_running(id)
        })
        .collect()
}

fn wipe(udd: &std::path::Path) -> Result<()> {
    if udd.exists() {
        fs::remove_dir_all(udd)
            .with_context(|| format!("wipe unsealed plaintext {}", udd.display()))?;
    }
    store::remove_browser_cache(udd);
    Ok(())
}

/// Remove the sealed data of a profile being deleted for good.
pub(in crate::space) fn forget(id: &str) {
    for engine in BrowserEngine::ALL {
        if let Ok(p) = data_path_for(id, engine) {
            let _ = fs::remove_file(p);
        }
    }
    if let Ok(p) = legacy_data_path(id) {
        let _ = fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(id: &str) -> StoredProfile {
        let mut p = StoredProfile::default();
        p.meta.id = id.into();
        p.meta.proxy_id = Some("proxy-marker-1".into());
        p.meta.folder = "Work".into();
        p.meta.extensions = vec!["ext-marker-1".into()];
        p.config.insert("name".into(), "Visible".into());
        p.config.insert("notes".into(), "secret notes marker".into());
        p.config.insert("navigator".into(), serde_json::json!({ "platform": "Win32-marker" }));
        p
    }

    #[test]
    fn a_locked_file_keeps_only_the_name_readable() {
        let _root = store::test_root("protect-stub");
        let p = plain("a1");
        profile::write_raw(&p).unwrap();
        let udd = udd_of("a1").unwrap();
        fs::create_dir_all(udd.join("Default")).unwrap();
        fs::write(udd.join("Default/Cookies"), b"cookie jar").unwrap();

        protect("a1", "long enough").unwrap();
        let body = fs::read_to_string(store::profiles_dir().unwrap().join("a1.json")).unwrap();
        for leak in ["proxy-marker-1", "secret notes marker", "Win32-marker", "ext-marker-1"] {
            assert!(!body.contains(leak), "{leak} readable in {body}");
        }
        assert!(body.contains("Visible") && body.contains("Work"));
        assert!(!udd.exists(), "the plaintext data is gone");
        let sealed = fs::read(data_path("a1").unwrap()).unwrap();
        assert!(!sealed.windows(10).any(|w| w == b"cookie jar"));

        let (full, key) = unlock("a1", "long enough").unwrap();
        assert_eq!(full.meta.proxy_id.as_deref(), Some("proxy-marker-1"));
        assert_eq!(full.config.get("notes").unwrap(), "secret notes marker");
        assert_eq!(fs::read(open_data("a1", &key).unwrap().join("Default/Cookies")).unwrap(), b"cookie jar");
        seal_data("a1", &key).unwrap();
        assert!(!udd.exists());
        assert_eq!(unlock("a1", "wrong one!").err().unwrap().to_string(), seal::WRONG_PASSWORD);
    }

    #[test]
    fn unprotect_and_a_new_password_round_trip() {
        let _root = store::test_root("protect-cycle");
        profile::write_raw(&plain("a2")).unwrap();
        assert_eq!(protect("a2", "short").err().unwrap().to_string(), TOO_SHORT);
        protect("a2", "first password").unwrap();
        change_password("a2", "first password", "second password").unwrap();
        assert!(unlock("a2", "first password").is_err());
        unprotect("a2", "second password").unwrap();
        let back = profile::load_raw("a2").unwrap();
        assert!(back.meta.lock.is_none());
        assert_eq!(back.meta.proxy_id.as_deref(), Some("proxy-marker-1"));
        assert_eq!(back.config.get("notes").unwrap(), "secret notes marker");
        assert!(!data_path("a2").unwrap().exists());
    }

    #[test]
    fn an_edit_is_sealed_again_and_the_open_part_is_kept() {
        let _root = store::test_root("protect-edit");
        profile::write_raw(&plain("a3")).unwrap();
        protect("a3", "long enough").unwrap();
        let (mut full, key) = unlock("a3", "long enough").unwrap();
        full.config.insert("notes".into(), "edited".into());
        full.meta.folder = "ignored".into();
        save_full(&full, &key).unwrap();
        let stub = profile::load_raw("a3").unwrap();
        assert_eq!(stub.meta.folder, "Work", "the folder belongs to set_folder");
        assert!(!shows_secrets(&stub));
        let (again, _) = unlock("a3", "long enough").unwrap();
        assert_eq!(again.config.get("notes").unwrap(), "edited");
    }

    #[test]
    fn all_engine_protect_unprotect_left_open_and_forget_parity() {
        let _root = store::test_root("protect-all-engines");
        let id = "a4-multi";
        profile::write_raw(&plain(id)).unwrap();
        for (eng, marker) in [
            (BrowserEngine::Chromix, b"cx-jar".as_slice()),
            (BrowserEngine::Chrome, b"gc-jar".as_slice()),
        ] {
            let udd = udd_of_for(id, eng).unwrap();
            fs::create_dir_all(udd.join("Default")).unwrap();
            fs::write(udd.join("Default/Cookies"), marker).unwrap();
        }

        protect(id, "long enough").unwrap();
        assert!(is_protected(id).unwrap());
        for eng in BrowserEngine::ALL {
            assert!(!udd_of_for(id, eng).unwrap().exists());
            assert!(data_path_for(id, eng).unwrap().is_file());
        }

        let (_, key) = unlock(id, "long enough").unwrap();
        let cx_udd = open_data_for(id, &key, BrowserEngine::Chromix).unwrap();
        assert_eq!(fs::read(cx_udd.join("Default/Cookies")).unwrap(), b"cx-jar");
        assert_eq!(left_open(), vec![id.to_string()]);
        seal_data_for(id, &key, BrowserEngine::Chromix).unwrap();
        assert!(!cx_udd.exists());
        assert!(left_open().is_empty());

        unprotect(id, "long enough").unwrap();
        assert!(!is_protected(id).unwrap());
        for (eng, marker) in [
            (BrowserEngine::Chromix, b"cx-jar".as_slice()),
            (BrowserEngine::Chrome, b"gc-jar".as_slice()),
        ] {
            assert!(!data_path_for(id, eng).unwrap().exists());
            assert_eq!(fs::read(udd_of_for(id, eng).unwrap().join("Default/Cookies")).unwrap(), marker);
        }

        protect(id, "long enough").unwrap();
        forget(id);
        for eng in BrowserEngine::ALL {
            assert!(!data_path_for(id, eng).unwrap().exists());
        }
    }

    #[test]
    fn empty_udd_dir_does_not_suppress_unsealing_sealed_archive() {
        let _root = store::test_root("protect-empty-udd");
        let id = "a5-empty";
        profile::write_raw(&plain(id)).unwrap();
        let cx_udd = udd_of_for(id, BrowserEngine::Chromix).unwrap();
        fs::create_dir_all(cx_udd.join("Default")).unwrap();
        fs::write(cx_udd.join("Default/Cookies"), b"real-cx-cookies").unwrap();
        protect(id, "long enough").unwrap();
        assert!(!cx_udd.exists());

        // Simulate an empty directory left behind before Start.
        fs::create_dir_all(&cx_udd).unwrap();
        let (_, key) = unlock(id, "long enough").unwrap();
        let opened = open_data_for(id, &key, BrowserEngine::Chromix).unwrap();
        assert_eq!(fs::read(opened.join("Default/Cookies")).unwrap(), b"real-cx-cookies");
    }
}
