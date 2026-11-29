//! Shell / system probes. Writes happen only inside a unique temp directory that is removed afterwards.
use crate::{R, Status::*};
use platform_windows::window::{TestWindow, pump_until};
use platform_windows::{ComApartment, from_wide, metrics::Pdh, wide};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Search::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> std::io::Result<Self> {
        let p = std::env::temp_dir().join(format!("vitrine-probe-{}", std::process::id()));
        std::fs::create_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn io(e: std::io::Error) -> crate::Fail {
    e.to_string().into()
}
fn hs(p: &std::path::Path) -> HSTRING {
    HSTRING::from(p.as_os_str())
}

pub fn layered() -> R {
    // SAFETY: GDI objects released below.
    unsafe {
        let w = TestWindow::new(WS_EX_LAYERED | WS_EX_TOOLWINDOW, WS_POPUP, "probe", (0, 0, 16, 16))?;
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 16,
                biHeight: -16,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(mem), &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(mem, bmp.into());
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let r = UpdateLayeredWindow(
            w.0,
            Some(screen),
            None,
            Some(&SIZE { cx: 16, cy: 16 }),
            Some(mem),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        r?;
        Ok((Supported, "per-pixel alpha update accepted".into()))
    }
}

pub fn dpi() -> R {
    // SAFETY: thread-scoped setting in a throwaway process.
    unsafe {
        let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if old.0.is_null() {
            return Err(Error::from_thread().into());
        }
        let w = TestWindow::new(WS_EX_TOOLWINDOW, WS_POPUP, "probe", (0, 0, 16, 16))?;
        Ok((Supported, format!("PMv2 set; window DPI {}", GetDpiForWindow(w.0))))
    }
}

pub fn hotkey() -> R {
    let mut out = vec![];
    let mut first = false;
    // SAFETY: registered keys are unregistered at once.
    unsafe {
        for (i, (n, m, k)) in [
            ("Alt+Space", MOD_ALT, VK_SPACE),
            ("Ctrl+Space", MOD_CONTROL, VK_SPACE),
            ("Win+Space", MOD_WIN, VK_SPACE),
            ("Ctrl+Alt+Space", MOD_CONTROL | MOD_ALT, VK_SPACE),
        ]
        .into_iter()
        .enumerate()
        {
            match RegisterHotKey(None, 1, m | MOD_NOREPEAT, k.0 as u32) {
                Ok(()) => {
                    let _ = UnregisterHotKey(None, 1);
                    out.push(format!("{n}=free"));
                    first |= i == 0;
                }
                Err(e) => out.push(format!("{n}=taken (0x{:08X})", e.code().0 as u32)),
            }
        }
    }
    Ok((if first { Supported } else { Fallback }, out.join(", ")))
}

static EVENTS: AtomicU32 = AtomicU32::new(0);
unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    EVENTS.fetch_add(1, Relaxed);
}

pub fn winevent() -> R {
    // SAFETY: hook removed before return.
    unsafe {
        let h = SetWinEventHook(
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_SHOW,
            None,
            Some(on_event),
            std::process::id(),
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if h.is_invalid() {
            return Err(Error::from_thread().into());
        }
        let t = platform_windows::qpc();
        let w = TestWindow::new(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "probe", (0, 0, 1, 1))?;
        let _ = ShowWindow(w.0, SW_SHOWNOACTIVATE);
        let got = pump_until(2000.0, || EVENTS.load(Relaxed) > 0);
        let _ = UnhookWinEvent(h);
        if got {
            Ok((Supported, format!("event delivered in {:.2} ms", platform_windows::ms_since(t))))
        } else {
            Err("no event within 2 s".into())
        }
    }
}

pub fn shnotify() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    let dir = TempDir::new().map_err(io)?;
    // SAFETY: pidl freed; registration removed. Message detection via a dedicated posted message.
    unsafe {
        let w = TestWindow::new(WS_EX_TOOLWINDOW, WS_POPUP, "probe", (0, 0, 1, 1))?;
        let pidl = ILCreateFromPathW(&hs(&dir.0));
        let entry = SHChangeNotifyEntry { pidl, fRecursive: TRUE };
        let id = SHChangeNotifyRegister(
            w.0,
            SHCNRF_InterruptLevel | SHCNRF_ShellLevel | SHCNRF_RecursiveInterrupt | SHCNRF_NewDelivery,
            SHCNE_DISKEVENTS.0 as i32,
            WM_APP + 1,
            1,
            &entry,
        );
        if id == 0 {
            ILFree(Some(pidl));
            return Err("registration failed".into());
        }
        std::fs::write(dir.0.join("a.txt"), b"x").map_err(io)?;
        let t = platform_windows::qpc();
        let mut got = false;
        while !got && platform_windows::ms_since(t) < 3000.0 {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                got |= m.message == WM_APP + 1;
                DispatchMessageW(&m);
            }
            MsgWaitForMultipleObjects(None, false, 5, QS_ALLINPUT);
        }
        let _ = SHChangeNotifyDeregister(id);
        ILFree(Some(pidl));
        if got {
            Ok((
                Supported,
                format!("file creation notified in {:.1} ms without polling", platform_windows::ms_since(t)),
            ))
        } else {
            Ok((Limited, "registered, but no notification within 3 s".into()))
        }
    }
}

pub fn appbar() -> R {
    // SAFETY: bar registered without reserving any space, then removed.
    unsafe {
        let w = TestWindow::new(WS_EX_TOOLWINDOW, WS_POPUP, "probe", (0, 0, 1, 1))?;
        let mut d = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: w.0,
            uCallbackMessage: WM_APP + 2,
            ..Default::default()
        };
        if SHAppBarMessage(ABM_NEW, &mut d) == 0 {
            return Err("ABM_NEW failed".into());
        }
        SHAppBarMessage(ABM_REMOVE, &mut d);
        let ok = SHAppBarMessage(ABM_GETTASKBARPOS, &mut d) != 0;
        let st = SHAppBarMessage(ABM_GETSTATE, &mut d);
        Ok((
            Supported,
            format!(
                "register/remove ok; taskbar query={ok} rect {:?} edge {} auto-hide={}",
                (d.rc.left, d.rc.top, d.rc.right, d.rc.bottom),
                d.uEdge,
                st & 1 == 1
            ),
        ))
    }
}

pub fn fileop() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    let dir = TempDir::new().map_err(io)?;
    let (src, dst) = (dir.0.join("nguồn 源.bin"), dir.0.join("dst"));
    std::fs::write(&src, b"vitrine").map_err(io)?;
    std::fs::create_dir(&dst).map_err(io)?;
    // SAFETY: COM usage on STA.
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_NO_UI)?;
        let s: IShellItem = SHCreateItemFromParsingName(&hs(&src), None)?;
        let t: IShellItem = SHCreateItemFromParsingName(&hs(&dst), None)?;
        op.CopyItem(&s, &t, None, None)?;
        op.PerformOperations()?;
        let aborted = op.GetAnyOperationsAborted()?.as_bool();
        let same = std::fs::read(dst.join("nguồn 源.bin")).map_err(io)? == b"vitrine";
        Ok((
            if same && !aborted { Supported } else { Limited },
            format!("Unicode file copied, content identical={same}, aborted={aborted}"),
        ))
    }
}

pub fn shellitem() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    // SAFETY: returned string freed.
    unsafe {
        let s: IShellItem = SHCreateItemFromParsingName(w!("shell:RecycleBinFolder"), None)?;
        let n = s.GetDisplayName(SIGDN_NORMALDISPLAY)?;
        let name = n.to_string().unwrap_or_default();
        CoTaskMemFree(Some(n.0.cast()));
        Ok((Supported, format!("virtual folder resolved: {name}")))
    }
}

pub fn imagefactory() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    // SAFETY: bitmap deleted.
    unsafe {
        let s: IShellItemImageFactory =
            SHCreateItemFromParsingName(w!("C:\\Windows\\Web\\Wallpaper\\Windows\\img0.jpg"), None)?;
        let t = platform_windows::qpc();
        let b = s.GetImage(SIZE { cx: 256, cy: 256 }, SIIGBF_BIGGERSIZEOK)?;
        let mut bm = BITMAP::default();
        GetObjectW(b.into(), size_of::<BITMAP>() as i32, Some((&raw mut bm).cast()));
        let _ = DeleteObject(b.into());
        Ok((Supported, format!("thumbnail {}x{} in {:.1} ms", bm.bmWidth, bm.bmHeight, platform_windows::ms_since(t))))
    }
}

pub fn wsearch() -> R {
    let _com = ComApartment::new(COINIT_APARTMENTTHREADED)?;
    // SAFETY: COM out params.
    unsafe {
        let m: ISearchManager = CoCreateInstance(&CSearchManager, None, CLSCTX_ALL)?;
        let cat = m.GetCatalog(w!("SystemIndex"))?;
        let items = cat.NumberOfItems()?;
        let (mut st, mut why) = Default::default();
        cat.GetCatalogStatus(&mut st, &mut why)?;
        let t = platform_windows::qpc();
        let idx = platform_windows::wsearch::SystemIndex::open()?;
        let n = idx.query("SELECT TOP 5 System.ItemName FROM SystemIndex WHERE System.FileName LIKE 'a%'")?.len();
        Ok((
            Supported,
            format!(
                "{items} indexed items, status {} (0 = idle), first connect+query {:.1} ms, {n} rows",
                st.0,
                platform_windows::ms_since(t)
            ),
        ))
    }
}

pub fn everything() -> R {
    // SAFETY: read-only lookup.
    let h = unsafe { FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), None) };
    if h.is_ok() {
        Ok((Unverified, "IPC window present; query not exercised".into()))
    } else {
        Ok((Fallback, "not running (optional, not installed by us)".into()))
    }
}

pub fn uia() -> R {
    let _com = ComApartment::new(COINIT_MULTITHREADED)?;
    // SAFETY: COM usage.
    unsafe {
        let a: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_ALL)?;
        let e = a.ElementFromHandle(FindWindowW(w!("Shell_TrayWnd"), None)?)?;
        let t = platform_windows::qpc();
        let n = e.FindAll(TreeScope_Descendants, &a.CreateTrueCondition()?)?.Length()?;
        Ok((
            if n > 0 { Supported } else { Limited },
            format!("{n} taskbar elements enumerated in {:.0} ms", platform_windows::ms_since(t)),
        ))
    }
}

pub fn etw_provider() -> R {
    let mut h = REGHANDLE::default();
    // SAFETY: unregistered immediately.
    unsafe {
        let r = EventRegister(&GUID::from_u128(0x5d1b0f2e_6c5a_4a6e_9b0a_7b8f3f2d1c01), None, None, &mut h);
        if r != 0 {
            return Err(Error::from(HRESULT::from_win32(r)).into());
        }
        EventUnregister(h);
    }
    Ok((Supported, "user-mode provider registered".into()))
}

pub fn etw_session() -> R {
    let name = wide("VitrineProbeSession");
    let base = size_of::<EVENT_TRACE_PROPERTIES>();
    let mut buf = vec![0u64; (base + name.len() * 2) / 8 + 1];
    let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
    // SAFETY: buffer holds the struct plus the session name.
    unsafe {
        (*p).Wnode.BufferSize = (buf.len() * 8) as u32;
        (*p).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*p).LoggerNameOffset = base as u32;
        let mut h = CONTROLTRACE_HANDLE::default();
        let r = StartTraceW(&mut h, PCWSTR(name.as_ptr()), p);
        if r == ERROR_ACCESS_DENIED {
            return Ok((
                Limited,
                "ERROR_ACCESS_DENIED: needs elevation or the Performance Log Users group; we do not self-elevate"
                    .into(),
            ));
        }
        r.ok()?;
        let _ = ControlTraceW(h, PCWSTR::null(), p, EVENT_TRACE_CONTROL_STOP);
    }
    Ok((Supported, "session started and stopped".into()))
}

pub fn gpu_counters() -> R {
    const P: &str = r"\GPU Engine(*)\Utilization Percentage";
    let q = Pdh::new(&[P, r"\GPU Process Memory(*)\Dedicated Usage"])?;
    // Known load: without it a 0% reading cannot be told apart from a broken counter.
    // Rate counters need two samples taken while the instance already exists.
    let (d, c) = crate::gfx::load_device()?;
    crate::gfx::load(&d, &c, 700.0)?;
    q.collect();
    crate::gfx::load(&d, &c, 1200.0)?;
    q.collect();
    let v = q.values(P).ok_or("counter array empty")?;
    let me = format!("pid_{}_", std::process::id());
    let own: f64 = v.iter().filter(|x| x.0.starts_with(&me)).map(|x| x.1).sum();
    let ev = format!("{} engine instances; self-generated GPU load read back as {own:.1}%", v.len());
    Ok((if own > 1.0 { Supported } else { Limited }, ev))
}

fn run_exe(cmd: &str, args: &[&str]) -> std::result::Result<String, crate::Fail> {
    let o = std::process::Command::new(cmd).args(args).output().map_err(io)?;
    Ok(format!(
        "exit {:?}: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout).trim().chars().take(160).collect::<String>().replace(['\r', '\n'], " ")
    ))
}

pub fn wpr() -> R {
    let ev = run_exe("wpr.exe", &["-status"])?;
    // SAFETY: shell helper, no args.
    let admin = unsafe { IsUserAnAdmin().as_bool() };
    if admin {
        Ok((Supported, ev))
    } else {
        Ok((Limited, format!("{ev} | present, but recording kernel profiles needs elevation")))
    }
}

pub fn presentmon() -> R {
    for d in std::env::var("PATH").unwrap_or_default().split(';') {
        if let Ok(rd) = std::fs::read_dir(d)
            && let Some(f) =
                rd.flatten().find(|f| f.file_name().to_string_lossy().to_lowercase().starts_with("presentmon"))
        {
            return Ok((Unverified, format!("found {}", f.path().display())));
        }
    }
    Ok((Unverified, "not on PATH; not installed by us. Also needs ETW rights".into()))
}

pub fn class_name(h: HWND) -> String {
    let mut b = [0u16; 128];
    // SAFETY: buffer length passed by slice.
    unsafe { GetClassNameW(h, &mut b) };
    from_wide(&b)
}
