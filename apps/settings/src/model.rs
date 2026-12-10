//! Every setting: where it lives, what it says, how it reads and writes. No drawing.
use theme::{Appearance, BarPlace, ColorMode, Corner, DockStyle, Edge, Hide, Language, Preset};
use ui::Rgb;
use windows::core::{HSTRING, Interface, Result};

pub type Get = fn(&Appearance) -> f32;
pub type Set = fn(&mut Appearance, f32);

/// One control. Choices and toggles use the index as their value.
pub enum Kind {
    Slider {
        min: f32,
        max: f32,
        unit: &'static str,
    },
    /// Up to four exclusive options side by side.
    Segments(&'static [&'static str]),
    /// More options, in a menu.
    Menu(&'static [&'static str]),
    Toggle,
    Swatches,
    /// Does something; has no value.
    Button(&'static str),
    /// Read-only keys.
    Keys(&'static str),
    Text(fn() -> String),
}

pub struct Row {
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    pub get: Get,
    pub set: Set,
    /// Why the setting has no effect right now, if it has none.
    pub blocked: fn(&Appearance) -> Option<&'static str>,
}

impl Row {
    fn when(mut self, f: fn(&Appearance) -> Option<&'static str>) -> Self {
        self.blocked = f;
        self
    }
    /// Changes the system instead of the settings file.
    #[cfg(test)]
    pub fn acts(&self) -> bool {
        matches!(self.kind, Kind::Button(_) | Kind::Keys(_) | Kind::Text(_)) || self.label == "Start with Windows"
    }
}

pub struct Group {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

pub struct Page {
    pub name: &'static str,
    pub glyph: &'static str,
    pub color: Rgb,
    /// Shows the material preview on top.
    pub preview: bool,
    pub groups: Vec<Group>,
}

fn row(label: &'static str, help: &'static str, kind: Kind, get: Get, set: Set) -> Row {
    Row { label, help, kind, get, set, blocked: |_| None }
}
fn act(label: &'static str, help: &'static str, button: &'static str, set: Set) -> Row {
    row(label, help, Kind::Button(button), |_| 0.0, set)
}
fn keys(label: &'static str, k: &'static str) -> Row {
    row(label, "", Kind::Keys(k), |_| 0.0, |_, _| {})
}
const fn pct() -> Kind {
    Kind::Slider { min: 0.0, max: 1.0, unit: "%" }
}
fn group(title: &'static str, rows: Vec<Row>) -> Group {
    Group { title, rows }
}

pub const SWATCHES: [Option<[u8; 3]>; 8] = [
    None,
    Some([0, 122, 255]),
    Some([175, 82, 222]),
    Some([255, 45, 85]),
    Some([255, 149, 0]),
    Some([52, 170, 90]),
    Some([0, 150, 160]),
    Some([110, 110, 118]),
];

const CORNERS: &[&str] =
    &["Off", "All windows", "Windows of this app", "Launchpad", "Search", "Show desktop", "Lock screen"];

fn corner(a: &Appearance, i: usize) -> f32 {
    a.corners[i] as usize as f32
}
fn set_corner(a: &mut Appearance, i: usize, v: f32) {
    a.corners[i] = Corner::ALL[(v as usize).min(Corner::ALL.len() - 1)];
}

fn needs_live(a: &Appearance) -> Option<&'static str> {
    if a.preset == Preset::NoEffects {
        Some("Quality is off")
    } else if a.in_screenshots || a.preset == Preset::Performance {
        Some("Only with Fixed look off")
    } else {
        None
    }
}
fn needs_effects(a: &Appearance) -> Option<&'static str> {
    (a.preset == Preset::NoEffects).then_some("Quality is off")
}

/// Our shortcut in the user's Startup folder, the fallback; no registry entry is made.
pub fn startup_link() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Windows\\Start Menu\\Programs\\Startup\\Vitrine.lnk")
}
/// Name of the sign-in task, one per user.
fn task_name() -> String {
    format!("Vitrine ({})", std::env::var("USERNAME").unwrap_or_default())
}

/// The sign-in task: it runs as soon as the desktop is there, while Windows holds back the Startup folder for
/// a while after sign-in. Runs as the user, without administrator rights.
fn task(on: bool, exe: &std::path::Path) -> Result<()> {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::TaskScheduler::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::BSTR;
    // SAFETY: COM on the UI thread; every string is a BSTR that lives for its call.
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        s.Connect(&none, &none, &none, &none)?;
        let root = s.GetFolder(&BSTR::from("\\"))?;
        let name = BSTR::from(task_name());
        if !on {
            return root.DeleteTask(&name, 0);
        }
        let def = s.NewTask(0)?;
        def.RegistrationInfo()?
            .SetDescription(&BSTR::from("Starts Vitrine at sign-in. Turn it off in Vitrine Settings."))?;
        let p = def.Principal()?;
        p.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
        p.SetRunLevel(TASK_RUNLEVEL_LUA)?;
        let st = def.Settings()?;
        st.SetDisallowStartIfOnBatteries(false.into())?;
        st.SetStopIfGoingOnBatteries(false.into())?;
        st.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
        st.SetMultipleInstances(TASK_INSTANCES_IGNORE_NEW)?;
        let who = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap_or_default(),
            std::env::var("USERNAME").unwrap_or_default()
        );
        let t: ILogonTrigger = def.Triggers()?.Create(TASK_TRIGGER_LOGON)?.cast()?;
        t.SetUserId(&BSTR::from(who))?;
        let a: IExecAction = def.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
        a.SetPath(&BSTR::from(exe.to_string_lossy().as_ref()))?;
        if let Some(d) = exe.parent() {
            a.SetWorkingDirectory(&BSTR::from(d.to_string_lossy().as_ref()))?;
        }
        root.RegisterTaskDefinition(
            &name,
            &def,
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )?;
        Ok(())
    }
}

/// For the uninstaller: turns Start with Windows off only where it starts this copy of Vitrine, so removing one
/// installation never changes another (for example a build started from its own folder).
pub fn startup_off_if_ours() {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::TaskScheduler::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::BSTR;
    let Ok(me) = std::env::current_exe() else { return };
    let ours = me.with_file_name("vitrine.exe");
    let same = |p: &str| {
        let p = p.trim_matches('"');
        !p.is_empty()
            && match (std::fs::canonicalize(p), std::fs::canonicalize(&ours)) {
                (Ok(a), Ok(b)) => a == b,
                _ => p.eq_ignore_ascii_case(&ours.to_string_lossy()),
            }
    };
    // SAFETY: COM initialised by the caller; strings live for their calls.
    unsafe {
        let _ = (|| -> Result<()> {
            let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            s.Connect(&none, &none, &none, &none)?;
            let root = s.GetFolder(&BSTR::from("\\"))?;
            let name = BSTR::from(task_name());
            let a: IExecAction = root.GetTask(&name)?.Definition()?.Actions()?.get_Item(1)?.cast()?;
            let mut path = BSTR::new();
            a.Path(&mut path)?;
            if same(&path.to_string()) {
                root.DeleteTask(&name, 0)?;
            }
            Ok(())
        })();
        let link = startup_link();
        let target = (|| -> Result<String> {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.cast::<IPersistFile>()?.Load(&HSTRING::from(link.as_os_str()), STGM_READ)?;
            let mut buf = [0u16; 260];
            l.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
            Ok(String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]))
        })();
        if target.is_ok_and(|t| same(&t)) {
            let _ = std::fs::remove_file(link);
        }
    }
}

/// Whether Vitrine starts at sign-in, by task or by shortcut.
pub fn starts_with_windows() -> bool {
    use windows::Win32::System::Com::*;
    use windows::Win32::System::TaskScheduler::*;
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::BSTR;
    if startup_link().exists() {
        return true;
    }
    // SAFETY: as in `task`.
    unsafe {
        (|| -> Result<bool> {
            let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            let none = VARIANT::default();
            s.Connect(&none, &none, &none, &none)?;
            Ok(s.GetFolder(&BSTR::from("\\"))?.GetTask(&BSTR::from(task_name())).is_ok())
        })()
        .unwrap_or(false)
    }
}

fn set_startup(on: bool) {
    let link = startup_link();
    let Ok(me) = std::env::current_exe() else { return };
    let exe = me.with_file_name("vitrine.exe");
    if !on {
        let _ = std::fs::remove_file(link);
        let _ = task(false, &exe);
        return;
    }
    // Only one of the two, or Vitrine would start twice.
    match task(true, &exe) {
        Ok(()) => {
            let _ = std::fs::remove_file(link);
            return;
        }
        Err(e) => platform_windows::log::write(&format!("sign-in task not possible ({e}), using the Startup folder")),
    }
    // SAFETY: COM on the UI thread; strings live for the calls.
    unsafe {
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        let _ = (|| -> Result<()> {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(exe.as_os_str()))?;
            if let Some(d) = exe.parent() {
                l.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
            }
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(link.as_os_str()), true)
        })();
    }
}

/// The search shortcut in use, else the first configured one.
fn search_key() -> String {
    let active = std::fs::read_to_string(ui::appearance::data_dir().join("search.active")).unwrap_or_default();
    if !active.trim().is_empty() {
        return active.trim().into();
    }
    let f = std::fs::read(ui::appearance::data_dir().join("search.json")).ok();
    let v: Option<serde_json::Value> = f.and_then(|b| serde_json::from_slice(&b).ok());
    let k = v.and_then(|v| v["hotkeys"][0].as_str().map(String::from));
    k.unwrap_or_else(|| "Alt+Space".into())
}

/// Rows that do not apply to the fixed bar, which is always at the bottom and always in sight.
fn fixed_bar(a: &Appearance) -> Option<&'static str> {
    a.dock_fixed().then_some("The fixed bar is always at the bottom, in sight")
}

pub fn pages() -> Vec<Page> {
    vec![
        Page {
            name: "Appearance",
            glyph: "\u{E790}",
            color: [0.20, 0.55, 0.96],
            preview: true,
            groups: vec![
                group(
                    "Theme",
                    vec![
                        row(
                            "Appearance",
                            "Auto follows Windows",
                            Kind::Segments(&["Auto", "Light", "Dark"]),
                            |a| a.mode as usize as f32,
                            |a, v| a.mode = [ColorMode::Auto, ColorMode::Light, ColorMode::Dark][(v as usize).min(2)],
                        ),
                        row(
                            "Language",
                            "Auto follows the Windows display language",
                            Kind::Segments(&Language::LABELS),
                            |a| Language::ALL.iter().position(|l| *l == a.language).unwrap_or(0) as f32,
                            |a, v| a.language = Language::ALL[(v as usize).min(Language::ALL.len() - 1)],
                        ),
                        row(
                            "Accent color",
                            "",
                            Kind::Swatches,
                            |a| SWATCHES.iter().position(|s| *s == a.accent).map_or(-1.0, |i| i as f32),
                            |a, v| a.accent = SWATCHES[(v as usize).min(SWATCHES.len() - 1)],
                        ),
                        row(
                            "Corner radius",
                            "",
                            Kind::Slider { min: 0.0, max: 40.0, unit: "px" },
                            |a| a.radius,
                            |a, v| a.radius = v,
                        ),
                    ],
                ),
                group(
                    "Material",
                    vec![
                        row(
                            "Fixed look",
                            "Same everywhere. Off: live glass, in Win+Shift+S screenshots only",
                            Kind::Toggle,
                            |a| a.in_screenshots as u8 as f32,
                            |a, v| a.in_screenshots = v > 0.5,
                        )
                        .when(needs_effects),
                        row("Clarity", "Higher lets more show through", pct(), |a| a.clarity, |a, v| a.clarity = v)
                            .when(needs_effects),
                        row(
                            "Text readability",
                            "Extra body behind text",
                            pct(),
                            |a| a.legibility,
                            |a, v| a.legibility = v,
                        )
                        .when(needs_effects),
                        row(
                            "Adapt to background",
                            "Panels switch between light and dark with what is behind them",
                            Kind::Toggle,
                            |a| a.adaptive as u8 as f32,
                            |a, v| a.adaptive = v > 0.5,
                        )
                        .when(|a| needs_live(a).or((a.mode != ColorMode::Auto).then_some("Only with Auto appearance"))),
                    ],
                ),
                group(
                    "Live glass effects",
                    vec![
                        row(
                            "Quality",
                            "Off is opaque and uses the least power",
                            Kind::Menu(&["Off", "Light", "Balanced", "Quality", "Ultra"]),
                            |a| Preset::ALL.iter().position(|p| *p == a.preset).unwrap_or(2) as f32,
                            |a, v| a.preset = Preset::ALL[(v as usize).min(4)],
                        ),
                        row("Blur", "", pct(), |a| a.blur, |a, v| a.blur = v).when(needs_live),
                        row("Refraction", "Bending at the edges", pct(), |a| a.refraction, |a, v| a.refraction = v)
                            .when(needs_live),
                        row("Dispersion", "Colour fringes", pct(), |a| a.dispersion, |a, v| a.dispersion = v).when(
                            |a| {
                                needs_live(a).or((!matches!(a.preset, Preset::Quality | Preset::Ultra))
                                    .then_some("Only with Quality or Ultra"))
                            },
                        ),
                        row("Highlights", "Light along the rim", pct(), |a| a.highlight, |a, v| a.highlight = v)
                            .when(needs_effects),
                    ],
                ),
            ],
        },
        Page {
            name: "Dock",
            glyph: "\u{E90C}",
            color: [0.36, 0.45, 0.95],
            preview: false,
            groups: vec![
                group(
                    "Icons",
                    vec![
                        row(
                            "Size",
                            "",
                            Kind::Slider { min: 32.0, max: 96.0, unit: "px" },
                            |a| a.dock_size,
                            |a, v| a.dock_size = v,
                        ),
                        row(
                            "Magnification",
                            "Growth of the icon under the pointer",
                            Kind::Slider { min: 1.0, max: 2.2, unit: "×" },
                            |a| a.dock_zoom,
                            |a, v| a.dock_zoom = v,
                        ),
                        row(
                            "Bounce while opening",
                            "",
                            Kind::Toggle,
                            |a| a.dock_bounce as u8 as f32,
                            |a, v| a.dock_bounce = v > 0.5,
                        ),
                    ],
                ),
                group(
                    "Position",
                    vec![
                        row(
                            "Style",
                            "Fixed: a bar along the bottom edge, like the Windows taskbar",
                            Kind::Segments(&["Floating", "Fixed"]),
                            |a| a.dock_style as usize as f32,
                            |a, v| a.dock_style = [DockStyle::Floating, DockStyle::Fixed][(v as usize).min(1)],
                        ),
                        row(
                            "Screen edge",
                            "",
                            Kind::Segments(&["Bottom", "Left", "Right"]),
                            |a| a.dock_edge as usize as f32,
                            |a, v| a.dock_edge = [Edge::Bottom, Edge::Left, Edge::Right][(v as usize).min(2)],
                        )
                        .when(fixed_bar),
                        row(
                            "Lock Dock",
                            "Always in sight, it never hides",
                            Kind::Toggle,
                            |a| a.dock_locked() as u8 as f32,
                            |a, v| a.lock_dock(v > 0.5),
                        )
                        .when(fixed_bar),
                        row(
                            "Auto-hide",
                            "Touch the screen edge to bring it back",
                            Kind::Segments(&["Never", "When covered", "Always"]),
                            |a| a.dock_hide as usize as f32,
                            |a, v| a.dock_hide = [Hide::Never, Hide::Smart, Hide::Always][(v as usize).min(2)],
                        )
                        .when(fixed_bar),
                        row(
                            "Reserve screen space",
                            "Maximized windows stop above the Dock",
                            Kind::Toggle,
                            |a| a.dock_reserve as u8 as f32,
                            |a, v| a.dock_reserve = v > 0.5,
                        )
                        .when(|a| {
                            if a.dock_fixed() {
                                Some("The fixed bar always keeps its space")
                            } else {
                                (a.dock_hide != Hide::Never).then_some("Only when it never hides")
                            }
                        }),
                    ],
                ),
                group(
                    "Contents",
                    vec![
                        row(
                            "Running apps",
                            "Show apps that are open but not pinned",
                            Kind::Toggle,
                            |a| a.dock_running as u8 as f32,
                            |a, v| a.dock_running = v > 0.5,
                        ),
                        row(
                            "Recycle Bin",
                            "",
                            Kind::Toggle,
                            |a| a.dock_trash as u8 as f32,
                            |a, v| a.dock_trash = v > 0.5,
                        ),
                    ],
                ),
                group(
                    "Windows taskbar",
                    vec![row(
                        "Hide the taskbar",
                        "The system tray is out of reach while it is hidden",
                        Kind::Toggle,
                        |a| a.replace_taskbar as u8 as f32,
                        |a, v| a.replace_taskbar = v > 0.5,
                    )],
                ),
            ],
        },
        Page {
            name: "Menu Bar",
            glyph: "\u{E8A7}",
            color: [0.13, 0.67, 0.52],
            preview: false,
            groups: vec![
                group(
                    "Position",
                    vec![row(
                        "Place",
                        "Integrated: in the bottom corners, next to the Dock",
                        Kind::Segments(&["Top", "Integrated"]),
                        |a| a.bar_place as usize as f32,
                        |a, v| a.bar_place = [BarPlace::Top, BarPlace::Integrated][(v as usize).min(1)],
                    )],
                ),
                group(
                    "",
                    vec![
                        row(
                            "Reserve screen space",
                            "Maximized windows stop below the bar",
                            Kind::Toggle,
                            |a| a.bar_reserve as u8 as f32,
                            |a, v| a.bar_reserve = v > 0.5,
                        )
                        .when(|a| a.bar_integrated().then_some("Only with the bar at the top")),
                        row(
                            "Seconds in the clock",
                            "",
                            Kind::Toggle,
                            |a| a.bar_seconds as u8 as f32,
                            |a, v| a.bar_seconds = v > 0.5,
                        ),
                        row(
                            "CPU and memory in the bar",
                            "Updated every two seconds",
                            Kind::Toggle,
                            |a| a.bar_system as u8 as f32,
                            |a, v| a.bar_system = v > 0.5,
                        ),
                        row(
                            "CPU, memory and disk in Today",
                            "The panel under the clock",
                            Kind::Toggle,
                            |a| a.today_system as u8 as f32,
                            |a, v| a.today_system = v > 0.5,
                        ),
                        row(
                            "App icons (experimental)",
                            "Notification icons of other programs in the bar; Windows keeps its own too",
                            Kind::Toggle,
                            |a| a.tray_icons as u8 as f32,
                            |a, v| a.tray_icons = v > 0.5,
                        ),
                    ],
                ),
                group(
                    "Control Center",
                    vec![row(
                        "Wheel step",
                        "How much one notch turns volume or brightness",
                        Kind::Slider { min: 0.01, max: 0.1, unit: "%" },
                        |a| a.wheel_step,
                        |a, v| a.wheel_step = v,
                    )],
                ),
            ],
        },
        Page {
            name: "Hot Corners",
            glyph: "\u{E740}",
            color: [0.95, 0.58, 0.14],
            preview: false,
            groups: vec![group(
                "Rest the pointer in a corner of the screen",
                vec![
                    row("Top left", "", Kind::Menu(CORNERS), |a| corner(a, 0), |a, v| set_corner(a, 0, v)),
                    row("Top right", "", Kind::Menu(CORNERS), |a| corner(a, 1), |a, v| set_corner(a, 1, v)),
                    row("Bottom left", "", Kind::Menu(CORNERS), |a| corner(a, 2), |a, v| set_corner(a, 2, v)),
                    row("Bottom right", "", Kind::Menu(CORNERS), |a| corner(a, 3), |a, v| set_corner(a, 3, v)),
                ],
            )],
        },
        Page {
            name: "Shortcuts",
            glyph: "\u{E765}",
            color: [0.60, 0.36, 0.90],
            preview: false,
            groups: vec![
                group(
                    "Anywhere",
                    vec![
                        row(
                            "Window shortcuts",
                            "Work while the Dock is running",
                            Kind::Toggle,
                            |a| a.shortcuts as u8 as f32,
                            |a, v| a.shortcuts = v > 0.5,
                        ),
                        keys("All windows", "Ctrl+Alt+↑"),
                        keys("Windows of this app", "Ctrl+Alt+↓"),
                        keys("Launchpad", "Ctrl+Alt+A"),
                        keys("Show desktop", "Ctrl+Alt+D"),
                    ],
                ),
                group(
                    "Windows key",
                    vec![row(
                        "Windows key opens Launchpad",
                        "Instead of the Start menu; Ctrl+Esc still opens Start",
                        Kind::Toggle,
                        |a| a.win_launchpad as u8 as f32,
                        |a, v| a.win_launchpad = v > 0.5,
                    )],
                ),
                group(
                    "Always",
                    vec![
                        row("Search", "Set in search.json", Kind::Text(search_key), |_| 0.0, |_, _| {}),
                        keys("Emergency: quit Vitrine", "Ctrl+Alt+Shift+Backspace"),
                    ],
                ),
                group(
                    "Files",
                    vec![
                        keys("Split view / compare panes", "F3 / F9"),
                        keys("Copy / move to the other pane", "F7 / F8"),
                        keys("Quick Look", "Space"),
                        keys("Rename one or many", "F2"),
                        keys("Color tag", "Ctrl+Alt+1…7"),
                    ],
                ),
            ],
        },
        Page {
            name: "General",
            glyph: "\u{E713}",
            color: [0.45, 0.49, 0.56],
            preview: false,
            groups: vec![
                group(
                    "Startup",
                    vec![
                        row(
                            "Start with Windows",
                            "Starts right after sign-in",
                            Kind::Toggle,
                            |_| starts_with_windows() as u8 as f32,
                            |_, v| set_startup(v > 0.5),
                        ),
                        act("Vitrine", "Menu bar, Dock and Search", "Start", |_, _| {
                            ui::appearance::launch("vitrine.exe", &[])
                        }),
                        act("Stop everything", "Windows returns to its own taskbar", "Quit", |_, _| {
                            ui::appearance::launch("vitrine.exe", &["--quit"])
                        }),
                    ],
                ),
                group(
                    "File manager",
                    vec![row(
                        "Open folders in Files",
                        "Folders, drives, Win+E and This PC. Open and Save dialogs stay Windows'",
                        Kind::Toggle,
                        |a| a.default_files as u8 as f32,
                        |a, v| a.default_files = v > 0.5,
                    )],
                ),
                group(
                    "Updates",
                    vec![
                        row(
                            "Check for updates daily",
                            "Asks GitHub for the newest version; nothing about you is sent",
                            Kind::Toggle,
                            |a| (a.update_check == Some(true)) as u8 as f32,
                            |a, v| a.update_check = Some(v > 0.5),
                        ),
                        act("Check now", "", "Check", |_, _| {
                            ui::appearance::launch("vitrine.exe", &["--check-update"])
                        }),
                    ],
                ),
                group(
                    "Launchpad",
                    vec![row(
                        "Frequently used apps",
                        "Counted on this computer only",
                        Kind::Toggle,
                        |a| a.launchpad_frequent as u8 as f32,
                        |a, v| a.launchpad_frequent = v > 0.5,
                    )],
                ),
                group(
                    "Energy",
                    vec![
                        row(
                            "Save battery",
                            "Simpler live glass while unplugged",
                            Kind::Toggle,
                            |a| a.save_battery as u8 as f32,
                            |a, v| a.save_battery = v > 0.5,
                        )
                        .when(needs_live),
                    ],
                ),
                group(
                    "Recovery",
                    vec![
                        act("Windows taskbar", "If it ever stays hidden", "Bring Back", |a, _| {
                            a.replace_taskbar = false;
                            ui::appearance::launch("dock.exe", &["--restore-taskbar"]);
                        }),
                        act("Settings and log files", "", "Open Folder", |_, _| {
                            ui::appearance::launch(
                                "vitrine-explorer.exe",
                                &[&ui::appearance::data_dir().to_string_lossy()],
                            )
                        }),
                        act("All settings", "Back to the defaults", "Reset…", |a, _| *a = Appearance::default()),
                    ],
                ),
                group(
                    "About",
                    vec![row(
                        "Version",
                        "",
                        Kind::Text(|| format!("Vitrine {}", env!("CARGO_PKG_VERSION"))),
                        |_| 0.0,
                        |_, _| {},
                    )],
                ),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_round_trips() {
        for p in pages() {
            for r in p.groups.iter().flat_map(|g| &g.rows).filter(|r| !r.acts()) {
                let values: Vec<f32> = match r.kind {
                    Kind::Slider { min, max, .. } => vec![min, (min + max) / 2.0, max],
                    Kind::Segments(o) | Kind::Menu(o) => (0..o.len()).map(|i| i as f32).collect(),
                    Kind::Toggle => vec![0.0, 1.0],
                    Kind::Swatches => (0..SWATCHES.len()).map(|i| i as f32).collect(),
                    _ => vec![],
                };
                for v in values {
                    let mut a = Appearance::default();
                    (r.set)(&mut a, v);
                    let a = a.sanitized();
                    assert!(((r.get)(&a) - v).abs() < 1e-4, "{}/{} {v}", p.name, r.label);
                }
            }
        }
    }
    #[test]
    fn groups_stay_small_and_choices_fit_their_control() {
        for p in pages() {
            for g in &p.groups {
                assert!(g.rows.len() <= 5, "{}/{}", p.name, g.title);
                for r in &g.rows {
                    match r.kind {
                        Kind::Segments(o) => assert!(o.len() <= 4, "{}", r.label),
                        Kind::Menu(o) => assert!(o.len() > 4, "{}", r.label),
                        _ => {}
                    }
                }
            }
        }
    }
    #[test]
    fn settings_without_effect_say_why() {
        let find = |n: &str| {
            let rows: Vec<Row> = pages().into_iter().flat_map(|p| p.groups).flat_map(|g| g.rows).collect();
            rows.into_iter().find(|r| r.label == n).map(|r| r.blocked).unwrap_or(|_| None)
        };
        let live = Appearance::default();
        let fixed = Appearance { in_screenshots: true, ..Appearance::default() };
        assert!(find("Blur")(&fixed).is_some() && find("Blur")(&live).is_none());
        assert!(find("Dispersion")(&live).is_some());
        assert!(find("Clarity")(&fixed).is_none());
    }

    /// Product names and keys stay as they are.
    #[test]
    fn everything_is_translated() {
        const SAME: &[&str] = &["", "Dock", "Launchpad", "Vitrine", "English", "Tiếng Việt", "Русский", "px", "%"];

        for language in Language::ALL.into_iter().filter(|l| !matches!(l, Language::Auto | Language::English)) {
            let mut missing = vec![];

            let mut check = |s: &'static str| {
                if !SAME.contains(&s) && !ui::lang::translated(language, s) {
                    missing.push(s);
                }
            };

            for p in pages() {
                check(p.name);

                for g in &p.groups {
                    check(g.title);

                    for r in &g.rows {
                        check(r.label);
                        check(r.help);

                        match r.kind {
                            Kind::Segments(options) | Kind::Menu(options) => {
                                options.iter().for_each(|s| check(s));
                            }
                            Kind::Button(s) => check(s),
                            _ => {}
                        }

                        if let Some(s) = (r.blocked)(&Appearance { preset: Preset::NoEffects, ..Default::default() }) {
                            check(s);
                        }
                    }
                }
            }

            missing.sort_unstable();
            missing.dedup();

            assert!(missing.is_empty(), "Missing translations for {language:?}: {missing:#?}");
        }
    }
}
