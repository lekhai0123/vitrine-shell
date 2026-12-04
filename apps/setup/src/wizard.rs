//! The installer's pages, as ordinary Windows dialogs (task dialogs): a welcome page, a progress page and a
//! closing page, with the program's own icon in the dialog and in the title bar.
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, w};

pub const TITLE: &str = "Vitrine Setup";
const PRIMARY: i32 = 100;

/// Vitrine's icon: the one embedded in this program (resource 1), or drawn here if it is missing.
pub fn icon() -> HICON {
    // SAFETY: plain resource lookup in our own module.
    let own = unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        LoadImageW(inst, PCWSTR(1 as _), IMAGE_ICON, 64, 64, LR_DEFAULTCOLOR).ok().map(|h| HICON(h.0))
    };
    own.unwrap_or_else(drawn)
}

/// A rounded square from sky blue to indigo with a white V.
fn drawn() -> HICON {
    const N: i32 = 64;
    let mut px = vec![0u8; (N * N * 4) as usize];
    let seg = |p: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
    };
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square, radius 15, anti-aliased edge.
            let r = 15.0;
            let (qx, qy) = ((fx - 32.0).abs() - (32.0 - r - 1.0), (fy - 32.0).abs() - (32.0 - r - 1.0));
            let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            let shape = (0.5 - out).clamp(0.0, 1.0);
            let k = ((fx + fy) / (2.0 * N as f32)).clamp(0.0, 1.0);
            let base = [
                0x5a as f32 + (0x5e - 0x5a) as f32 * k,
                0xc8 as f32 + (0x5c - 0xc8) as f32 * k,
                0xfa as f32 + (0xe6 - 0xfa) as f32 * k,
            ];
            let d = seg((fx, fy), (20.0, 20.0), (32.0, 45.0)).min(seg((fx, fy), (44.0, 20.0), (32.0, 45.0)));
            let v = (4.2 - d).clamp(0.0, 1.0);
            let c = [0, 1, 2].map(|i| base[i] + (255.0 - base[i]) * v);
            let i = ((y * N + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[c[2] as u8, c[1] as u8, c[0] as u8, (shape * 255.0) as u8]);
        }
    }
    // SAFETY: a top-down 32-bit DIB sized for the pixels; GDI objects released once the icon owns copies.
    unsafe {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: N,
                biHeight: -N,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(color) = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast(), px.len());
        let mask = CreateBitmap(N, N, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() };
        let h = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        h
    }
}

/// Progress shared with the worker: (fraction, current step, outcome once finished).
type Shared = Arc<Mutex<(f32, String, Option<Result<(), String>>)>>;

/// What a page's callback needs.
struct State {
    icon: HICON,
    /// Progress pages: (fraction, current step, result once finished).
    work: Option<Shared>,
    job: Option<Box<dyn FnOnce() + Send>>,
}

unsafe extern "system" fn callback(
    h: HWND,
    n: TASKDIALOG_NOTIFICATIONS,
    _w: WPARAM,
    l: LPARAM,
    data: isize,
) -> HRESULT {
    // SAFETY: `data` is the State of the dialog that is running (see `show`); the link text is a NUL-terminated
    // string owned by the dialog for the call.
    unsafe {
        let s = &mut *(data as *mut State);
        match n {
            TDN_CREATED => {
                let _ = SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(s.icon.0 as isize)));
                let _ = SendMessageW(h, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(s.icon.0 as isize)));
                if let Some(job) = s.job.take() {
                    // Nothing to press while the files are written.
                    let _ =
                        SendMessageW(h, TDM_ENABLE_BUTTON.0 as u32, Some(WPARAM(IDCANCEL.0 as usize)), Some(LPARAM(0)));
                    let _ = SendMessageW(h, TDM_SET_PROGRESS_BAR_RANGE.0 as u32, None, Some(LPARAM(100 << 16)));
                    std::thread::spawn(job);
                }
            }
            TDN_TIMER => {
                if let Some(w) = &s.work {
                    let (k, step, done) =
                        w.lock().map(|g| (g.0, g.1.clone(), g.2.is_some())).unwrap_or((1.0, String::new(), true));
                    let _ =
                        SendMessageW(h, TDM_SET_PROGRESS_BAR_POS.0 as u32, Some(WPARAM((k * 100.0) as usize)), None);
                    let text = HSTRING::from(step);
                    let _ = SendMessageW(
                        h,
                        TDM_SET_ELEMENT_TEXT.0 as u32,
                        Some(WPARAM(TDE_CONTENT.0 as usize)),
                        Some(LPARAM(text.as_ptr() as isize)),
                    );
                    if done {
                        let _ = SendMessageW(h, TDM_CLICK_BUTTON.0 as u32, Some(WPARAM(IDOK.0 as usize)), None);
                    }
                }
            }
            TDN_BUTTON_CLICKED if s.work.is_some() => {
                // Only the finished work closes the progress page.
                let done = s.work.as_ref().and_then(|w| w.lock().ok().map(|g| g.2.is_some())).unwrap_or(true);
                return if done { S_OK } else { S_FALSE };
            }
            TDN_HYPERLINK_CLICKED => {
                let _ = ShellExecuteW(Some(h), w!("open"), PCWSTR(l.0 as *const u16), None, None, SW_SHOWNORMAL);
            }
            _ => {}
        }
        S_OK
    }
}

#[derive(Default)]
pub struct Page<'a> {
    pub instruction: &'a str,
    pub content: &'a str,
    /// The main button besides Cancel/Close, or none.
    pub primary: Option<&'a str>,
    pub check: Option<&'a str>,
    pub details: Option<&'a str>,
    pub footer: Option<&'a str>,
    pub error: bool,
    pub warning: bool,
}

/// Shows a page. Returns (primary chosen, checkbox ticked).
pub fn show(p: &Page) -> (bool, bool) {
    run(p, None)
}

/// A progress page that runs `job` on another thread. `job` reports (fraction, step) through the closure it is
/// given and returns its outcome.
pub fn progress<F>(instruction: &str, job: F) -> Result<(), String>
where
    F: FnOnce(&dyn Fn(f32, &str)) -> Result<(), String> + Send + 'static,
{
    let work = Arc::new(Mutex::new((0.0f32, String::from("Preparing…"), None)));
    let w2 = work.clone();
    let task: Box<dyn FnOnce() + Send> = Box::new(move || {
        let report = |k: f32, s: &str| {
            if let Ok(mut g) = w2.lock() {
                (g.0, g.1) = (k, s.to_string());
            }
        };
        let r = job(&report);
        if let Ok(mut g) = w2.lock() {
            g.0 = 1.0;
            g.2 = Some(r);
        }
    });
    run(&Page { instruction, content: "Preparing…", ..Default::default() }, Some((work.clone(), task)));
    let r = work.lock().ok().and_then(|mut g| g.2.take());
    r.unwrap_or_else(|| Err("Setup was interrupted.".into()))
}

type Work = (Shared, Box<dyn FnOnce() + Send>);

fn run(p: &Page, work: Option<Work>) -> (bool, bool) {
    let wide = |s: &str| HSTRING::from(s);
    let (title, instr, content) = (wide(TITLE), wide(p.instruction), wide(p.content));
    let primary = p.primary.map(wide);
    let check = p.check.map(wide);
    let details = p.details.map(wide);
    let footer = p.footer.map(wide);
    let buttons: Vec<TASKDIALOG_BUTTON> =
        primary.iter().map(|t| TASKDIALOG_BUTTON { nButtonID: PRIMARY, pszButtonText: PCWSTR(t.as_ptr()) }).collect();
    let icon = icon();
    let progress = work.is_some();
    let mut state = State { icon, work: work.as_ref().map(|w| w.0.clone()), job: work.map(|w| w.1) };
    let mut flags = TDF_ENABLE_HYPERLINKS | TDF_POSITION_RELATIVE_TO_WINDOW | TDF_SIZE_TO_CONTENT;
    if check.is_some() {
        flags |= TDF_VERIFICATION_FLAG_CHECKED;
    }
    if progress {
        flags |= TDF_SHOW_PROGRESS_BAR | TDF_CALLBACK_TIMER;
    } else {
        flags |= TDF_ALLOW_DIALOG_CANCELLATION;
    }
    let main_icon = if p.error {
        TASKDIALOGCONFIG_0 { pszMainIcon: TD_ERROR_ICON }
    } else if p.warning {
        TASKDIALOGCONFIG_0 { pszMainIcon: TD_WARNING_ICON }
    } else {
        flags |= TDF_USE_HICON_MAIN;
        TASKDIALOGCONFIG_0 { hMainIcon: icon }
    };
    let common = if progress || primary.is_some() { TDCBF_CANCEL_BUTTON } else { TDCBF_CLOSE_BUTTON };
    let ptr = |o: &Option<HSTRING>| o.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
    let cfg = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: flags,
        dwCommonButtons: common,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        Anonymous1: main_icon,
        pszMainInstruction: PCWSTR(instr.as_ptr()),
        pszContent: PCWSTR(content.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: if buttons.is_empty() { std::ptr::null() } else { buttons.as_ptr() },
        nDefaultButton: if primary.is_some() { PRIMARY } else { 0 },
        pszVerificationText: ptr(&check),
        pszExpandedInformation: ptr(&details),
        pszCollapsedControlText: if details.is_some() { w!("Show details") } else { PCWSTR::null() },
        pszExpandedControlText: if details.is_some() { w!("Hide details") } else { PCWSTR::null() },
        pszFooter: ptr(&footer),
        pfCallback: Some(callback),
        lpCallbackData: &mut state as *mut State as isize,
        cxWidth: if progress { 260 } else { 0 },
        ..Default::default()
    };
    let (mut pressed, mut ticked) = (0i32, BOOL(0));
    // SAFETY: every string and the state outlive the modal call.
    let r = unsafe { TaskDialogIndirect(&cfg, Some(&mut pressed), None, Some(&mut ticked)) };
    // SAFETY: made above, no longer shown.
    unsafe {
        let _ = DestroyIcon(icon);
    }
    (r.is_ok() && pressed == PRIMARY, ticked.as_bool())
}
