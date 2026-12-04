//! Updates: once a day, if the user agreed, asks GitHub for the newest release. A newer one is offered with a
//! question; the installed copy then downloads the installer, checks its SHA-256 against the digest GitHub publishes
//! for the file, installs it quietly and starts again. Other copies (a build, the portable zip) open the release page.
//!
//! What goes on the network: one HTTPS request to api.github.com for the latest release, and the installer download
//! when the user says yes. No identifier, setting or usage data is sent; the user agent is a fixed "Vitrine".
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ui::lang::{fill, t};
use windows::Win32::Foundation::HWND;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

const API: &str = "https://api.github.com/repos/lekhai0123/vitrine-shell/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: (u32, u32, u32),
    pub tag: String,
    pub page: String,
    /// The installer: download address and its SHA-256 (lower-case hex), when GitHub gives a digest.
    pub setup: Option<(String, String)>,
}

pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut p = s.trim().trim_start_matches(['v', 'V']).split('.').map(|x| x.parse::<u32>().ok());
    Some((p.next()??, p.next()??, p.next().unwrap_or(Some(0))?))
}

/// The parts of GitHub's "latest release" answer that matter here.
pub fn parse_release(json: &[u8]) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let tag = v["tag_name"].as_str()?.to_string();
    let version = parse_version(&tag)?;
    let page = v["html_url"].as_str().unwrap_or_default().to_string();
    let want = format!("Vitrine-{}.{}.{}-setup.exe", version.0, version.1, version.2);
    let setup = v["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(want.as_str())).and_then(|a| {
        let url = a["browser_download_url"].as_str()?;
        let digest = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        (url.starts_with("https://") && digest.len() == 64).then(|| (url.to_string(), digest))
    });
    Some(Release { version, tag, page, setup })
}

/// HTTPS GET; redirects within HTTPS are followed. At most `limit` bytes.
fn get(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("only https")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    // SAFETY: every handle is checked and closed below; buffers outlive the calls that fill them.
    unsafe {
        let session =
            WinHttpOpen(w!("Vitrine"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return Err("no network session".into());
        }
        let _ = WinHttpSetTimeouts(session, 10_000, 10_000, 15_000, 30_000);
        let close = |h: *mut core::ffi::c_void| {
            if !h.is_null() {
                let _ = WinHttpCloseHandle(h);
            }
        };
        let conn = WinHttpConnect(session, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0);
        let req = if conn.is_null() {
            std::ptr::null_mut()
        } else {
            WinHttpOpenRequest(
                conn,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        let r = (|| -> Result<Vec<u8>, String> {
            if req.is_null() {
                return Err(format!("cannot reach {host}"));
            }
            let headers: Vec<u16> = "Accept: application/vnd.github+json\r\n".encode_utf16().collect();
            let _ = WinHttpAddRequestHeaders(req, &headers, WINHTTP_ADDREQ_FLAG_ADD);
            WinHttpSendRequest(req, None, None, 0, 0, 0).map_err(|e| e.message())?;
            WinHttpReceiveResponse(req, std::ptr::null_mut()).map_err(|e| e.message())?;
            let (mut code, mut len) = (0u32, 4u32);
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut code).cast()),
                &mut len,
                std::ptr::null_mut(),
            )
            .map_err(|e| e.message())?;
            if code != 200 {
                return Err(format!("HTTP {code}"));
            }
            let mut out = Vec::new();
            loop {
                let mut n = 0u32;
                WinHttpQueryDataAvailable(req, &mut n).map_err(|e| e.message())?;
                if n == 0 {
                    return Ok(out);
                }
                let at = out.len();
                if at + n as usize > limit {
                    return Err("answer too large".into());
                }
                out.resize(at + n as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(req, out[at..].as_mut_ptr().cast(), n, &mut read).map_err(|e| e.message())?;
                out.truncate(at + read as usize);
            }
        })();
        close(req);
        close(conn);
        close(session);
        r
    }
}

fn sha256(data: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    // SAFETY: the pseudo-handle needs no opening; buffers sized for SHA-256.
    let ok = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.is_ok();
    ok.then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn latest() -> Result<Release, String> {
    parse_release(&get(API, 1 << 20)?).ok_or_else(|| "unexpected answer from GitHub".into())
}

pub fn newer(r: &Release) -> bool {
    parse_version(VERSION).is_some_and(|me| r.version > me)
}

/// This copy, when it was installed by the installer (which then sits beside it).
fn installed_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    dir.join("vitrine-setup.exe").exists().then_some(dir)
}

fn open(url: &str) {
    // SAFETY: plain shell call with strings that live for it.
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

/// Downloads, verifies and starts the installer, which stops this Vitrine, installs and starts the new one.
fn install(r: &Release, dir: &Path) -> Result<(), String> {
    let (url, want) = r.setup.as_ref().ok_or("this release has no verifiable installer")?;
    let data = get(url, 128 << 20)?;
    let got = sha256(&data).ok_or("cannot compute SHA-256")?;
    if &got != want {
        return Err("the download does not match its published SHA-256; nothing was installed".into());
    }
    let tmp = std::env::temp_dir().join(format!("Vitrine-{}-setup.exe", r.tag.trim_start_matches('v')));
    std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
    std::process::Command::new(&tmp)
        .args(["--quiet", "--start", "--dir"])
        .arg(dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn ask(title: &str, text: &str, yes: &str, no: &str) -> bool {
    ui::menu::ask(HWND::default(), title, text, yes, no)
}

/// Offers a newer release. Returns once the user answered (and the installer started, if chosen).
pub fn offer(r: &Release) {
    let title = fill("Vitrine {} is available", &[&r.tag.trim_start_matches('v')]);
    match installed_dir() {
        Some(dir) if r.setup.is_some() => {
            if ask(
                &title,
                &fill("You have {}. Update now? Vitrine restarts by itself.", &[&VERSION]),
                t("Update"),
                t("Later"),
            ) && let Err(e) = install(r, &dir)
            {
                platform_windows::log::write(&format!("update failed: {e}"));
                if ask(t("Update failed"), &e, t("Open the page"), t("Close")) {
                    open(&r.page);
                }
            }
        }
        _ => {
            if ask(&title, &fill("You have {}. Open the release page?", &[&VERSION]), t("Open the page"), t("Later")) {
                open(&r.page);
            }
        }
    }
}

fn stamp_file() -> PathBuf {
    ui::appearance::data_dir().join("update.json")
}
fn last_check() -> u64 {
    std::fs::read(stamp_file())
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["last_check"].as_u64())
        .unwrap_or(0)
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `vitrine --check-update` (Settings › Check now): checks at once and always answers.
pub fn check_now() {
    ui::lang::set(ui::appearance::load().language);
    match latest() {
        Ok(r) if newer(&r) => offer(&r),
        Ok(_) => {
            ask(
                t("Vitrine is up to date"),
                &fill("You have the newest version, {}.", &[&VERSION]),
                t("OK"),
                t("Close"),
            );
        }
        Err(e) => {
            ask(t("Could not check for updates"), &e, t("OK"), t("Close"));
        }
    }
    let _ = std::fs::write(stamp_file(), format!("{{\"last_check\": {}}}", now()));
}

/// The supervisor's background duty: the first question, then a check a day while the user wants it.
pub fn background(stop: impl Fn() -> bool + Send + 'static) {
    let _ = std::thread::Builder::new().name("updates".into()).spawn(move || {
        // Not while the desktop is still starting.
        for _ in 0..60 {
            if stop() {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        ui::lang::set(ui::appearance::load().language);
        if ui::appearance::load().update_check.is_none() {
            let yes = ask(
                t("Check for updates?"),
                t("Once a day Vitrine can ask GitHub for the newest version. Nothing about you is sent."),
                t("Check daily"),
                t("No"),
            );
            let _ = ui::appearance::update(|a| a.update_check = Some(yes));
            ui::appearance::announce();
        }
        let mut offered = None;
        while !stop() {
            let a = ui::appearance::load();
            if a.update_check == Some(true) && now().saturating_sub(last_check()) >= DAY {
                let _ = std::fs::write(stamp_file(), format!("{{\"last_check\": {}}}", now()));
                match latest() {
                    Ok(r) if newer(&r) && offered.as_ref() != Some(&r.tag) => {
                        ui::lang::set(a.language);
                        offered = Some(r.tag.clone());
                        offer(&r);
                    }
                    Ok(_) => {}
                    Err(e) => platform_windows::log::write(&format!("update check failed: {e}")),
                }
            }
            for _ in 0..600 {
                if stop() {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.1.12"), Some((0, 1, 12)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("next"), None);
        assert!((0, 1, 10) > (0, 1, 9));
    }

    #[test]
    fn release_answer() {
        let d = "a".repeat(64);
        let json = format!(
            r#"{{"tag_name":"v0.2.0","html_url":"https://github.com/x/releases/tag/v0.2.0","assets":[
            {{"name":"Vitrine-0.2.0-portable.zip","browser_download_url":"https://g/zip","digest":"sha256:{d}"}},
            {{"name":"Vitrine-0.2.0-setup.exe","browser_download_url":"https://g/setup","digest":"sha256:{}"}}]}}"#,
            d.to_uppercase()
        );
        let r = parse_release(json.as_bytes()).unwrap();
        assert_eq!(r.version, (0, 2, 0));
        assert_eq!(r.setup, Some(("https://g/setup".into(), d.clone())));
        // No digest, or not https: nothing to install from.
        let bare = r#"{"tag_name":"v0.2.0","assets":[{"name":"Vitrine-0.2.0-setup.exe","browser_download_url":"http://g/s"}]}"#;
        assert_eq!(parse_release(bare.as_bytes()).unwrap().setup, None);
    }

    #[test]
    fn hash() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
