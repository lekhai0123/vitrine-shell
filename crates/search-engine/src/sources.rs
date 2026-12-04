//! Applications (shell:AppsFolder), Windows Settings pages and the Windows Search backend.
use crate::score::Query;
use crate::{Hit, Kind};
use platform_windows::wsearch::SystemIndex;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::*;
use windows::core::{PWSTR, Result};

pub struct App {
    pub name: String,
    pub folded: String,
    pub target: String,
    /// File name of the program it starts, folded and without extension ("cmd" for Command Prompt); empty when
    /// unknown (packaged apps). Typing it finds the app, as in the Start menu.
    pub program: String,
    /// The entry is that program itself (Command Prompt is cmd.exe), not a shortcut that starts it with arguments
    /// (a developer prompt, Anaconda): typing the program's name prefers the program itself.
    pub direct: bool,
}

impl App {
    pub fn new(name: &str, target: &str, program: &str) -> Self {
        Self {
            name: name.into(),
            folded: crate::fold::fold(name),
            target: target.into(),
            program: program_name(program),
            direct: !program_name(target).is_empty(),
        }
    }
}

/// "C:\Windows\System32\cmd.exe" or "{GUID}\cmd.exe" gives "cmd"; anything that is not a program gives "".
pub fn program_name(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or("");
    match file.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") && !stem.is_empty() => crate::fold::fold(stem),
        _ => String::new(),
    }
}

unsafe fn take(p: Result<PWSTR>) -> Option<String> {
    let p = p.ok()?;
    // SAFETY: shell-allocated, NUL-terminated, freed once.
    unsafe {
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

/// Where a shortcut-backed entry points (System.Link.TargetParsingPath), if anywhere.
unsafe fn link_target(it: &IShellItem) -> String {
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::core::{GUID, Interface};
    const TARGET: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };
    // SAFETY: COM object of this thread; the string is shell-allocated and freed by `take`.
    unsafe { it.cast::<IShellItem2>().ok().and_then(|i| take(i.GetString(&TARGET))).unwrap_or_default() }
}

/// Requires COM on this thread.
pub fn apps() -> Result<Vec<App>> {
    let mut out = vec![];
    // SAFETY: COM calls on the creating apartment.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let en: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut one = [None];
            let mut got = 0;
            if en.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(it) = one[0].take() else { break };
            let name = take(it.GetDisplayName(SIGDN_NORMALDISPLAY));
            let id = take(it.GetDisplayName(SIGDN_PARENTRELATIVEPARSING));
            if let (Some(name), Some(id)) = (name, id) {
                // The program: in the entry's own name ("{GUID}\\cmd.exe"), or where its shortcut points.
                let program = if program_name(&id).is_empty() { link_target(&it) } else { id.clone() };
                out.push(App::new(&name, &format!("shell:AppsFolder\\{id}"), &program));
            }
        }
    }
    Ok(out)
}

/// (title, extra keywords, URI)
pub const SETTINGS: &[(&str, &str, &str)] = &[
    ("Display", "màn hình độ phân giải resolution scale hdr", "ms-settings:display"),
    ("Sound", "âm thanh loa micro volume audio", "ms-settings:sound"),
    ("Notifications", "thông báo focus", "ms-settings:notifications"),
    ("Power & sleep", "nguồn ngủ battery pin", "ms-settings:powersleep"),
    ("Storage", "lưu trữ ổ đĩa disk", "ms-settings:storagesense"),
    ("Multitasking", "đa nhiệm snap desktop", "ms-settings:multitasking"),
    ("About this PC", "thông tin hệ thống system version", "ms-settings:about"),
    ("Bluetooth & devices", "thiết bị device", "ms-settings:bluetooth"),
    ("Printers & scanners", "máy in printer", "ms-settings:printers"),
    ("Mouse", "chuột", "ms-settings:mousetouchpad"),
    ("Typing", "bàn phím keyboard", "ms-settings:typing"),
    ("Network status", "mạng internet", "ms-settings:network-status"),
    ("Wi-Fi", "wifi mạng không dây wireless", "ms-settings:network-wifi"),
    ("Ethernet", "mạng dây", "ms-settings:network-ethernet"),
    ("VPN", "mạng riêng ảo", "ms-settings:network-vpn"),
    ("Proxy", "mạng", "ms-settings:network-proxy"),
    ("Background", "hình nền wallpaper", "ms-settings:personalization-background"),
    ("Colors", "màu sắc theme dark mode chế độ tối", "ms-settings:personalization-colors"),
    ("Lock screen", "màn hình khóa", "ms-settings:lockscreen"),
    ("Themes", "chủ đề giao diện", "ms-settings:themes"),
    ("Taskbar", "thanh tác vụ", "ms-settings:taskbar"),
    ("Apps & features", "ứng dụng gỡ cài đặt uninstall", "ms-settings:appsfeatures"),
    ("Default apps", "ứng dụng mặc định", "ms-settings:defaultapps"),
    ("Startup apps", "khởi động cùng windows", "ms-settings:startupapps"),
    ("Your info", "tài khoản account", "ms-settings:yourinfo"),
    ("Sign-in options", "đăng nhập password mật khẩu pin", "ms-settings:signinoptions"),
    ("Date & time", "ngày giờ múi giờ timezone", "ms-settings:dateandtime"),
    ("Language", "ngôn ngữ bộ gõ", "ms-settings:regionlanguage"),
    ("Region", "vùng định dạng", "ms-settings:regionformatting"),
    ("Magnifier", "kính lúp trợ năng accessibility", "ms-settings:easeofaccess-magnifier"),
    ("Windows Update", "cập nhật", "ms-settings:windowsupdate"),
    ("Windows Security", "bảo mật defender", "ms-settings:windowsdefender"),
    ("Troubleshoot", "khắc phục sự cố", "ms-settings:troubleshoot"),
    ("For developers", "nhà phát triển", "ms-settings:developers"),
    ("Privacy", "quyền riêng tư", "ms-settings:privacy"),
];

fn lit(s: &str) -> String {
    s.replace('\'', "''")
}

/// SQL for tokens; `contains` uses the word index, otherwise a substring scan of indexed names.
pub fn sql(q: &Query, contains: bool) -> String {
    // Measured here: CONTAINS ignores diacritics ("bao*" finds "Báo"), LIKE does not.
    let preds: Vec<String> = q
        .raw
        .split_whitespace()
        .map(|t| {
            if contains {
                let t: String = t.chars().filter(|c| *c != '"').collect();
                format!("CONTAINS(System.FileName,'\"{}*\"')", lit(&t))
            } else {
                let t: String = t
                    .chars()
                    .map(|c| if matches!(c, '%' | '_' | '[') { format!("[{c}]") } else { c.to_string() })
                    .collect();
                format!("System.FileName LIKE '%{}%'", lit(&t))
            }
        })
        .collect();
    format!("SELECT TOP 200 System.ItemPathDisplay FROM SystemIndex WHERE SCOPE='file:' AND {}", preds.join(" AND "))
}

pub fn file_hit(path: &str, score: i32) -> Hit {
    let (dir, name) = path.rsplit_once('\\').unwrap_or(("", path));
    Hit { kind: Kind::File, title: name.into(), subtitle: dir.into(), target: path.into(), score }
}

/// Indexed files, unverified, unordered. Empty when the query is blank.
pub fn indexed(idx: &SystemIndex, q: &Query, cancelled: &dyn Fn() -> bool) -> Result<Vec<Hit>> {
    let mut rows = vec![];
    for contains in [true, false] {
        if cancelled() || !rows.is_empty() {
            break;
        }
        // A one-letter substring scan of the whole catalog is useless and slow.
        if !contains && q.needle().chars().count() < 2 {
            break;
        }
        rows = idx.query(&sql(q, contains))?;
    }
    Ok(rows
        .iter()
        .filter(|p| !p.to_lowercase().contains("\\start menu\\"))
        .filter_map(|p| {
            let name = p.rsplit('\\').next()?;
            let mut s = crate::score::score(q, &crate::fold::fold(name))?;
            if q.has_accents() && name.to_lowercase().contains(&q.raw) {
                s += 150;
            }
            Some(file_hit(p, s))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sql_is_escaped() {
        let q = Query::new("o'neil 50%_[x \"y");
        let c = sql(&q, true);
        assert!(c.contains("o''neil*") && c.matches('"').count().is_multiple_of(2), "{c}");
        let l = sql(&q, false);
        assert!(l.contains("%o''neil%") && l.contains("50[%][_][[]x"), "{l}");
        // No unbalanced quote may reach the provider.
        assert!(c.matches('\'').count().is_multiple_of(2) && l.matches('\'').count().is_multiple_of(2));
    }
    #[test]
    fn settings_are_unique() {
        let mut u: Vec<_> = SETTINGS.iter().map(|s| s.2).collect();
        u.sort();
        u.dedup();
        assert_eq!(u.len(), SETTINGS.len());
    }
}
