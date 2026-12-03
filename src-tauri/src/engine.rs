use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserEngine {
    Chromix,
    Chrome,
    #[serde(rename = "shardx")]
    ShardX,
}

impl Default for BrowserEngine {
    fn default() -> Self {
        default_engine()
    }
}

impl BrowserEngine {
    pub const ALL: [BrowserEngine; 3] = [
        BrowserEngine::ShardX,
        BrowserEngine::Chromix,
        BrowserEngine::Chrome,
    ];

    pub const fn user_data_dir_name(self) -> &'static str {
        match self {
            BrowserEngine::ShardX => "user-data",
            BrowserEngine::Chromix => "user-data-chromix",
            BrowserEngine::Chrome => "user-data-chrome",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BrowserEngine::Chromix => "Chromix",
            BrowserEngine::Chrome => "Google Chrome",
            BrowserEngine::ShardX => "ShardX",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChromeValidation {
    pub valid: bool,
    pub path: String,
    pub version: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub active_engine: BrowserEngine,
    pub default_engine: BrowserEngine,
    pub chromix_default_build: bool,
    pub chromix_installed: bool,
    pub chromix_version: Option<String>,
    pub shardx_installed: bool,
    pub detected_chrome_path: Option<String>,
    pub chrome_validation: Option<ChromeValidation>,
}

pub fn default_engine() -> BrowserEngine {
    if cfg!(feature = "chromix-default") {
        BrowserEngine::Chromix
    } else {
        BrowserEngine::ShardX
    }
}

pub fn active_engine() -> BrowserEngine {
    #[cfg(test)]
    if !crate::store::test_config_set() {
        return default_engine();
    }
    crate::settings::load()
        .ok()
        .and_then(|s| s.browser_engine)
        .unwrap_or_else(default_engine)
}

/// Active managed engine for background capabilities (GPU caps, Web Store checks).
/// Never resolves to Google Chrome; falls back to the build default managed engine.
pub fn active_managed_engine() -> BrowserEngine {
    match active_engine() {
        BrowserEngine::Chrome => default_engine(),
        other => other,
    }
}

pub fn engine_status() -> EngineStatus {
    let active = active_engine();
    let default = default_engine();
    let chromix_installed = crate::runtime::is_engine_installed(BrowserEngine::Chromix);
    let chromix_version = chromix_installed.then(|| crate::runtime::CHROMIX_VERSION.to_string());
    let shardx_installed = crate::runtime::is_engine_installed(BrowserEngine::ShardX);

    let configured_chrome = {
        #[cfg(test)]
        let load = crate::store::test_config_set();
        #[cfg(not(test))]
        let load = true;
        if load {
            crate::settings::load()
                .ok()
                .and_then(|s| s.chrome_path)
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
        } else {
            None
        }
    };

    let detected_validation = detect_chrome_validated();
    let detected_chrome_path = detected_validation.as_ref().map(|v| v.path.clone());
    let chrome_validation = match configured_chrome {
        Some(path) => Some(validate_chrome(&path)),
        None => detected_validation,
    };

    EngineStatus {
        active_engine: active,
        default_engine: default,
        chromix_default_build: cfg!(feature = "chromix-default"),
        chromix_installed,
        chromix_version,
        shardx_installed,
        detected_chrome_path,
        chrome_validation,
    }
}

fn detect_chrome_validated() -> Option<ChromeValidation> {
    for candidate in chrome_candidates() {
        let s = candidate.to_string_lossy();
        if candidate.exists() {
            let val = validate_chrome(&s);
            if val.valid {
                return Some(val);
            }
        }
    }
    None
}

pub fn detect_chrome() -> Option<String> {
    detect_chrome_validated().map(|v| v.path)
}

fn chrome_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            out.push(PathBuf::from(pf).join("Google\\Chrome\\Application\\chrome.exe"));
        } else {
            out.push(PathBuf::from(r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            out.push(PathBuf::from(pf86).join("Google\\Chrome\\Application\\chrome.exe"));
        } else {
            out.push(PathBuf::from(r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(PathBuf::from(local).join("Google\\Chrome\\Application\\chrome.exe"));
        }
        for root in [windows_registry_app_path(true), windows_registry_app_path(false)]
            .into_iter()
            .flatten()
        {
            if !out.contains(&root) {
                out.push(root);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        if let Some(home) = dirs::home_dir() {
            out.push(home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        for p in [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/local/bin/google-chrome",
            "/opt/google/chrome/google-chrome",
            "/opt/google/chrome/chrome",
        ] {
            out.push(PathBuf::from(p));
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn windows_registry_app_path(hklm: bool) -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
    };
    let root = if hklm { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER };
    let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\chrome.exe\0"
        .encode_utf16()
        .collect();
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: `subkey` is null-terminated UTF-16 and `buf` is `size` bytes.
    let rc = unsafe {
        RegGetValueW(
            root,
            subkey.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 || size < 2 {
        return None;
    }
    let n = (size as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n])
        .trim_end_matches('\0')
        .trim()
        .trim_matches('"')
        .to_string();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

fn invalid_chrome(path: &str, err: impl Into<String>) -> ChromeValidation {
    ChromeValidation {
        valid: false,
        path: path.to_string(),
        version: None,
        error: Some(err.into()),
    }
}

pub(crate) fn strip_matching_quotes(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_prefix('"')
        .and_then(|u| u.strip_suffix('"'))
        .map(str::trim)
        .unwrap_or(t)
}

fn is_rejected_engine_path(path: &Path) -> bool {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if fname.contains("shardx") || fname.contains("chromix") {
        return true;
    }
    #[cfg(target_os = "macos")]
    for anc in path.ancestors() {
        if anc.extension().and_then(|e| e.to_str()) == Some("app") {
            let app_name = anc
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if app_name.contains("shardx") || app_name.contains("chromix") {
                return true;
            }
        }
    }
    if let Ok(rt) = crate::runtime::runtime_dir() {
        let rt_canon = std::fs::canonicalize(&rt).unwrap_or(rt);
        let p_canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if p_canon.starts_with(&rt_canon) {
            return true;
        }
    }
    false
}

pub fn validate_chrome(path: &str) -> ChromeValidation {
    let trimmed = strip_matching_quotes(path);
    if trimmed.is_empty() {
        return invalid_chrome(trimmed, "No Google Chrome executable path was provided.");
    }
    #[cfg(target_os = "macos")]
    let pb = {
        let p = PathBuf::from(trimmed);
        if p.is_dir() && p.extension().and_then(|e| e.to_str()) == Some("app") {
            let inner = p.join("Contents").join("MacOS").join("Google Chrome");
            if inner.is_file() { inner } else { p }
        } else {
            p
        }
    };
    #[cfg(not(target_os = "macos"))]
    let pb = PathBuf::from(trimmed);

    let normalized = pb.to_string_lossy().into_owned();
    if !pb.exists() {
        return invalid_chrome(&normalized, "The selected Google Chrome executable does not exist.");
    }
    if !pb.is_file() {
        return invalid_chrome(&normalized, "The selected Google Chrome path is not a file.");
    }
    if is_rejected_engine_path(&pb) {
        return invalid_chrome(
            &normalized,
            "The selected file belongs to ShardX or Chromix rather than Google Chrome.",
        );
    }

    validate_chrome_platform(&pb, &normalized)
}

#[cfg(target_os = "windows")]
fn validate_chrome_platform(pb: &Path, normalized: &str) -> ChromeValidation {
    let ext = pb
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if ext.as_deref() != Some("exe") {
        return invalid_chrome(normalized, "Selected Chrome path must be a Windows .exe executable.");
    }
    if !has_pe_signature(pb) {
        return invalid_chrome(normalized, "Selected file is not a valid Windows executable.");
    }
    match read_windows_pe_chrome_info(pb) {
        Ok((company, product, version)) => {
            if !is_google_chrome_pe_identity(&company, &product) {
                return invalid_chrome(
                    normalized,
                    format!(
                        "Executable is not Google Chrome (Product: {}, Company: {}).",
                        if product.is_empty() { "unknown" } else { &product },
                        if company.is_empty() { "unknown" } else { &company }
                    ),
                );
            }
            if version.is_empty() {
                return invalid_chrome(normalized, "Google Chrome executable has no version metadata.");
            }
            ChromeValidation {
                valid: true,
                path: normalized.to_string(),
                version: Some(version),
                error: None,
            }
        }
        Err(e) => invalid_chrome(normalized, e),
    }
}

#[cfg(target_os = "macos")]
fn validate_chrome_platform(pb: &Path, normalized: &str) -> ChromeValidation {
    if !has_macho_magic(pb) {
        return invalid_chrome(normalized, "Selected file is not a macOS Mach-O executable.");
    }
    let plist = pb
        .parent()
        .and_then(|p| p.parent())
        .map(|contents| contents.join("Info.plist"));
    let Some(plist) = plist.filter(|p| p.is_file()) else {
        return invalid_chrome(normalized, "Google Chrome bundle Info.plist was not found.");
    };
    let xml = match read_plist_as_xml(&plist) {
        Ok(x) => x,
        Err(e) => return invalid_chrome(normalized, e),
    };
    match parse_macos_info_plist_xml(&xml) {
        Ok((bundle_id, version)) => {
            if bundle_id != "com.google.Chrome" {
                return invalid_chrome(
                    normalized,
                    format!("Bundle identifier is '{bundle_id}', expected 'com.google.Chrome'."),
                );
            }
            ChromeValidation {
                valid: true,
                path: normalized.to_string(),
                version,
                error: None,
            }
        }
        Err(e) => invalid_chrome(normalized, e),
    }
}

#[cfg(target_os = "linux")]
fn validate_chrome_platform(pb: &Path, normalized: &str) -> ChromeValidation {
    let canon = std::fs::canonicalize(pb).unwrap_or_else(|_| pb.to_path_buf());
    if is_rejected_engine_path(&canon) {
        return invalid_chrome(
            normalized,
            "The selected file belongs to ShardX or Chromix rather than Google Chrome.",
        );
    }
    let file_name = pb
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let canon_name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_chrome_name = |n: &str| {
        matches!(
            n,
            "chrome" | "google-chrome" | "google-chrome-stable" | "google-chrome-beta" | "google-chrome-unstable"
        )
    };
    let is_official_wrapper = matches!(
        file_name.as_str(),
        "google-chrome" | "google-chrome-stable"
    ) && is_trusted_linux_wrapper_dir(pb)
        && is_shell_wrapper_for_chrome(pb);

    if !is_official_wrapper && (!has_elf_magic(&canon) || (!is_chrome_name(&file_name) && !is_chrome_name(&canon_name))) {
        return invalid_chrome(normalized, "Selected file is not a valid Google Chrome Linux executable.");
    }
    match probe_chrome_version_cli(pb) {
        Ok(version) => ChromeValidation {
            valid: true,
            path: normalized.to_string(),
            version: Some(version),
            error: None,
        },
        Err(e) => invalid_chrome(normalized, e),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn validate_chrome_platform(_pb: &Path, normalized: &str) -> ChromeValidation {
    invalid_chrome(normalized, "Google Chrome discovery is unsupported on this platform.")
}

#[allow(dead_code)]
fn has_pe_signature(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut dos = [0u8; 64];
    if f.read_exact(&mut dos).is_err() || &dos[0..2] != b"MZ" {
        return false;
    }
    let pe_off = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]) as u64;
    if pe_off < 64 || f.seek(SeekFrom::Start(pe_off)).is_err() {
        return false;
    }
    let mut sig = [0u8; 4];
    f.read_exact(&mut sig).is_ok() && &sig == b"PE\0\0"
}

#[allow(dead_code)]
fn is_google_chrome_pe_identity(company: &str, product: &str) -> bool {
    let comp = company.trim().to_ascii_lowercase();
    let prod = product.trim().to_ascii_lowercase();
    (comp == "google llc" || comp == "google inc.") && prod == "google chrome"
}

#[cfg(target_os = "windows")]
fn read_windows_pe_chrome_info(path: &Path) -> Result<(String, String, String), String> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "version")]
    extern "system" {
        fn GetFileVersionInfoSizeW(lptstrFilename: *const u16, lpdwHandle: *mut u32) -> u32;
        fn GetFileVersionInfoW(
            lptstrFilename: *const u16,
            dwHandle: u32,
            dwLen: u32,
            lpData: *mut c_void,
        ) -> i32;
        fn VerQueryValueW(
            pBlock: *const c_void,
            lpSubBlock: *const u16,
            lplpBuffer: *mut *const c_void,
            puLen: *mut u32,
        ) -> i32;
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut handle = 0u32;
    // SAFETY: `wide` is null-terminated UTF-16.
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 {
        return Err("Executable carries no Windows version resource (not Google Chrome).".into());
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: `data` has `size` bytes allocated.
    let ok = unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, data.as_mut_ptr() as *mut c_void) };
    if ok == 0 {
        return Err("Failed to read Windows version resource.".into());
    }

    fn slice_in_data(data: &[u8], ptr: *const c_void, byte_len: usize) -> Option<&[u8]> {
        if ptr.is_null() || byte_len == 0 {
            return None;
        }
        let base = data.as_ptr() as usize;
        let end = base.checked_add(data.len())?;
        let p = ptr as usize;
        let p_end = p.checked_add(byte_len)?;
        if p < base || p_end > end {
            return None;
        }
        Some(&data[(p - base)..(p_end - base)])
    }

    let query_str = |subblock: &str| -> Option<String> {
        let sub: Vec<u16> = subblock.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ptr: *const c_void = std::ptr::null();
        let mut len = 0u32;
        // SAFETY: `data` is a valid version info buffer; `sub` is null-terminated UTF-16.
        let ok = unsafe { VerQueryValueW(data.as_ptr() as *const c_void, sub.as_ptr(), &mut ptr, &mut len) };
        if ok == 0 {
            return None;
        }
        let byte_len = (len as usize).checked_mul(2)?;
        let bytes = slice_in_data(&data, ptr, byte_len)?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_ne_bytes(c))
            .take_while(|&u| u != 0)
            .collect();
        Some(String::from_utf16_lossy(&units).trim().to_string())
    };

    let mut codepages = vec!["040904B0".to_string(), "040904E4".to_string()];
    let trans_sub: Vec<u16> = "\\VarFileInfo\\Translation\0".encode_utf16().collect();
    let mut tptr: *const c_void = std::ptr::null();
    let mut tlen = 0u32;
    // SAFETY: `data` is valid version resource block; `trans_sub` is null-terminated UTF-16.
    if unsafe { VerQueryValueW(data.as_ptr() as *const c_void, trans_sub.as_ptr(), &mut tptr, &mut tlen) } != 0 {
        if let Some(bytes) = slice_in_data(&data, tptr, tlen as usize) {
            if bytes.len() >= 4 {
                let lang = u16::from_ne_bytes([bytes[0], bytes[1]]);
                let cp = u16::from_ne_bytes([bytes[2], bytes[3]]);
                codepages.insert(0, format!("{lang:04X}{cp:04X}"));
            }
        }
    }

    for cp in codepages {
        let company = query_str(&format!("\\StringFileInfo\\{cp}\\CompanyName"));
        let product = query_str(&format!("\\StringFileInfo\\{cp}\\ProductName"));
        let version = query_str(&format!("\\StringFileInfo\\{cp}\\FileVersion"));
        if company.is_some() || product.is_some() {
            return Ok((
                company.unwrap_or_default(),
                product.unwrap_or_default(),
                version.unwrap_or_default(),
            ));
        }
    }
    Err("Executable has no StringFileInfo metadata (not Google Chrome).".into())
}

#[allow(dead_code)]
fn has_macho_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        u32::from_be_bytes(magic),
        0xFEEDFACE | 0xFEEDFACF | 0xCEFAEDFE | 0xCFFAEDFE | 0xCAFEBABE | 0xBEBAFECA
    )
}

#[cfg(target_os = "macos")]
fn read_plist_as_xml(plist: &Path) -> Result<String, String> {
    let bytes = std::fs::read(plist).map_err(|e| format!("Failed to read Info.plist: {e}"))?;
    if bytes.starts_with(b"bplist") {
        let out = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "xml1", "-o", "-"])
            .arg(plist)
            .output()
            .map_err(|e| format!("Failed to decode Info.plist: {e}"))?;
        if !out.status.success() {
            return Err("Failed to parse binary Info.plist.".into());
        }
        return String::from_utf8(out.stdout)
            .map_err(|_| "Info.plist XML output is not UTF-8.".into());
    }
    String::from_utf8(bytes).map_err(|_| "Info.plist is not valid UTF-8.".into())
}

#[allow(dead_code)]
fn parse_macos_info_plist_xml(xml: &str) -> Result<(String, Option<String>), String> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut dict_depth = 0usize;
    let mut in_key = false;
    let mut in_string = false;
    let mut text_buf = String::new();
    let mut current_key: Option<String> = None;
    let mut bundle_id: Option<String> = None;
    let mut version: Option<String> = None;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"dict" => {
                    dict_depth += 1;
                    current_key = None;
                }
                b"key" if dict_depth == 1 => {
                    in_key = true;
                    text_buf.clear();
                }
                b"string" if dict_depth == 1 => {
                    in_string = true;
                    text_buf.clear();
                }
                _ => {
                    if dict_depth == 1 {
                        current_key = None;
                    }
                }
            },
            Ok(Event::Empty(_)) => {
                if dict_depth == 1 {
                    current_key = None;
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"dict" => {
                    dict_depth = dict_depth.saturating_sub(1);
                    current_key = None;
                }
                b"key" if in_key => {
                    in_key = false;
                    current_key = Some(std::mem::take(&mut text_buf));
                }
                b"string" if in_string => {
                    in_string = false;
                    let val = std::mem::take(&mut text_buf);
                    if let Some(ref k) = current_key {
                        match k.as_str() {
                            "CFBundleIdentifier" => bundle_id = Some(val),
                            "CFBundleShortVersionString" => version = Some(val),
                            _ => {}
                        }
                    }
                    current_key = None;
                }
                _ => {}
            },
            Ok(Event::Text(t)) if in_key || in_string => {
                let raw = t.xml_content().map_err(|e| e.to_string())?;
                let text = quick_xml::escape::unescape(&raw)
                    .map_err(|e| e.to_string())?;
                text_buf.push_str(&text);
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Invalid Info.plist XML: {e}")),
            _ => {}
        }
        buf.clear();
    }

    let bid = bundle_id.ok_or_else(|| "Info.plist missing CFBundleIdentifier.".to_string())?;
    Ok((bid, version))
}

#[allow(dead_code)]
fn has_elf_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"\x7FELF"
}

#[cfg(target_os = "linux")]
fn is_trusted_linux_wrapper_dir(path: &Path) -> bool {
    let in_trusted = |p: &Path| {
        p.starts_with("/opt/google/chrome")
            || p.starts_with("/usr/bin")
            || p.starts_with("/usr/local/bin")
            || p.starts_with("/snap")
    };
    let Ok(canon) = std::fs::canonicalize(path) else {
        return false;
    };
    in_trusted(&canon)
}

#[cfg(target_os = "linux")]
fn is_shell_wrapper_for_chrome(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    (text.starts_with("#!/bin/sh") || text.starts_with("#!/bin/bash"))
        && text.contains("/opt/google/chrome/chrome")
        && Path::new("/opt/google/chrome/chrome").is_file()
        && has_elf_magic(Path::new("/opt/google/chrome/chrome"))
}

#[allow(dead_code)]
fn parse_chrome_version_output(stdout: &str) -> Result<String, String> {
    let trimmed = stdout.trim();
    let rest = trimmed
        .strip_prefix("Google Chrome ")
        .ok_or_else(|| format!("Unexpected --version output: {trimmed:?} (expected 'Google Chrome <version>')."))?;
    let ver = rest.split_whitespace().next().unwrap_or("").trim();
    if ver.is_empty() || !ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Err(format!("Unreadable Google Chrome version in {trimmed:?}."));
    }
    Ok(ver.to_string())
}

#[cfg(target_os = "linux")]
fn probe_chrome_version_cli(pb: &Path) -> Result<String, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(pb)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to run Chrome --version: {e}"))?;
    let stdout_pipe = child.stdout.take();
    let reader_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(out) = stdout_pipe {
            let _ = out.take(16 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let raw = reader_handle.join().unwrap_or_default();
                if !status.success() {
                    return Err(format!("Chrome --version exited with status {status}"));
                }
                let stdout = String::from_utf8_lossy(&raw);
                return parse_chrome_version_output(&stdout);
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader_handle.join();
                    return Err("Timed out running Chrome --version.".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader_handle.join();
                return Err(format!("Failed waiting for Chrome --version: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_engine_matches_feature_flag() {
        if cfg!(feature = "chromix-default") {
            assert_eq!(default_engine(), BrowserEngine::Chromix);
        } else {
            assert_eq!(default_engine(), BrowserEngine::ShardX);
        }
    }

    #[test]
    fn active_managed_engine_never_returns_chrome() {
        let _root = crate::store::test_root("engine-managed");
        let mut s = crate::settings::load().unwrap();
        s.browser_engine = Some(BrowserEngine::Chrome);
        crate::settings::save(&s).unwrap();
        assert_eq!(active_engine(), BrowserEngine::Chrome);
        assert_ne!(active_managed_engine(), BrowserEngine::Chrome);
        assert_eq!(active_managed_engine(), default_engine());

        s.browser_engine = Some(BrowserEngine::Chromix);
        crate::settings::save(&s).unwrap();
        assert_eq!(active_managed_engine(), BrowserEngine::Chromix);
    }

    #[test]
    fn validate_chrome_rejects_missing_and_non_chrome_files() {
        let _root = crate::store::test_root("validate-chrome");
        let missing = validate_chrome("/no/such/chrome.exe");
        assert!(!missing.valid);
        assert!(missing.error.is_some());

        let blank = validate_chrome("   ");
        assert!(!blank.valid);

        let dir = _root.path.join("fake");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake.bat");
        std::fs::write(&script, "@echo Google Chrome 134.0.0.0\n").unwrap();
        let bad_script = validate_chrome(&script.to_string_lossy());
        assert!(!bad_script.valid);

        let chromix_named = dir.join("chromix-chrome.exe");
        std::fs::write(&chromix_named, b"MZ").unwrap();
        let bad_name = validate_chrome(&chromix_named.to_string_lossy());
        assert!(!bad_name.valid);
        assert!(bad_name.error.unwrap().contains("Chromix"));

        let shardx_named = dir.join("ShardX.exe");
        std::fs::write(&shardx_named, b"MZ").unwrap();
        let bad_shardx = validate_chrome(&shardx_named.to_string_lossy());
        assert!(!bad_shardx.valid);

        // Quoted paths strip matching quotes; parent dir containing "chromix" does not
        // falsely trigger the filename rejection (fails later on PE/magic check instead).
        let nested = dir.join("chromix-parent").join("chrome.exe");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, b"not-a-pe").unwrap();
        let quoted = format!("\"{}\"", nested.display());
        let nested_res = validate_chrome(&quoted);
        assert!(!nested_res.valid);
        assert_eq!(nested_res.path, nested.to_string_lossy());
        assert!(
            !nested_res.error.as_deref().unwrap_or("").contains("belongs to ShardX or Chromix"),
            "{:?}",
            nested_res.error
        );
    }

    #[test]
    fn macos_info_plist_xml_validation_accepts_only_com_google_chrome() {
        let chrome_plist = r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>com.google.Chrome</string>
            <key>CFBundleShortVersionString</key><string>134.0.6998.89</string>
        </dict></plist>"#;
        let (bid, ver) = parse_macos_info_plist_xml(chrome_plist).unwrap();
        assert_eq!(bid, "com.google.Chrome");
        assert_eq!(ver.as_deref(), Some("134.0.6998.89"));

        let chromium_plist = r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict>
            <key>CFBundleIdentifier</key><string>org.chromium.Chromium</string>
            <key>CFBundleShortVersionString</key><string>157.0.8103.78</string>
        </dict></plist>"#;
        let (bid2, _) = parse_macos_info_plist_xml(chromium_plist).unwrap();
        assert_ne!(bid2, "com.google.Chrome");

        let nested_and_empty_plist = r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict>
            <key>Nested</key><dict><key>CFBundleIdentifier</key><string>com.evil.Fake</string></dict>
            <key>CFBundleIdentifier</key><true/><string>com.google.Chrome</string>
        </dict></plist>"#;
        assert!(parse_macos_info_plist_xml(nested_and_empty_plist).is_err());
    }

    #[test]
    fn linux_version_parser_rejects_chromium_and_random_output() {
        assert_eq!(
            parse_chrome_version_output("Google Chrome 134.0.6998.88 \n").unwrap(),
            "134.0.6998.88"
        );
        assert!(parse_chrome_version_output("Chromium 157.0.8103.78").is_err());
        assert!(parse_chrome_version_output("hello world").is_err());
    }

    #[test]
    fn pe_chrome_identity_check_is_strict() {
        assert!(is_google_chrome_pe_identity("Google LLC", "Google Chrome"));
        assert!(is_google_chrome_pe_identity("Google Inc.", "Google Chrome"));
        assert!(!is_google_chrome_pe_identity("The Chromium Authors", "Chromium"));
        assert!(!is_google_chrome_pe_identity("ShardBrowser", "ShardX"));
    }
}
