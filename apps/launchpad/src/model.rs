//! What is on the grid and in which order. Apps are known by their shell target, so the arrangement survives
//! updates, and an app that is missing for a while comes back to its place. No drawing, no system calls.
use search_engine::sources::App;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Stored in English, shown translated.
pub const TOOLS: &str = "System tools";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    Folder { folder: String, apps: Vec<String> },
    App(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub items: Vec<Entry>,
    pub hidden: HashSet<String>,
    /// Weight and day (since 1970) of the last start, per app.
    pub used: HashMap<String, (f32, u32)>,
}

/// Parsing name inside the apps folder.
fn id(target: &str) -> &str {
    target.strip_prefix("shell:AppsFolder\\").unwrap_or(target)
}

/// Shortcuts that are no programs: web links, help, documents, configuration, uninstallers. Typing still finds them.
pub fn extra(a: &App) -> bool {
    let t = id(&a.target).to_lowercase();
    if t.contains("://") {
        return true;
    }
    // A path that ends in a plain name is a folder.
    let last = t.rsplit('\\').next().unwrap_or("");
    if t.contains('\\') && !last.contains('.') && !last.contains('!') {
        return true;
    }
    let ext = t.rsplit(['\\', '/']).next().and_then(|f| f.rsplit_once('.')).map_or("", |x| x.1);
    const DOCS: &[&str] = &[
        "chm", "hlp", "htm", "html", "mht", "url", "website", "txt", "ini", "cfg", "xml", "pdf", "rtf", "md", "log",
        "doc", "docx", "xls", "xlsx", "chw",
    ];
    const WORDS: &[&str] =
        &["uninstall", "readme", "release notes", "user guide", "documentation", "go bo ", "license agreement"];
    DOCS.contains(&ext) || WORDS.iter().any(|w| a.folded.contains(w))
}

/// Windows' own maintenance programs; `admin` are the names in the Administrative Tools folder. Everyday ones that happen to live in the system folder are not.
pub fn tool(a: &App, admin: &HashSet<String>) -> bool {
    if admin.contains(&a.folded) {
        return true;
    }
    const SYSTEM: &[&str] = &["{1ac14e77-02e7-4e5d-b744-2eb1ae5198b7}", "{d65231b0-b2f1-4857-a4ce-a8e7c6ea7d27}"];
    const EVERYDAY: &[&str] = &[
        "win32calc.exe",
        "calc.exe",
        "notepad.exe",
        "mspaint.exe",
        "snippingtool.exe",
        "stikynot.exe",
        "wordpad.exe",
        "write.exe",
        "taskmgr.exe",
        "control.exe",
    ];
    let t = id(&a.target).to_lowercase();
    let file = t.rsplit('\\').next().unwrap_or("");
    let here = SYSTEM.iter().any(|s| t.starts_with(s)) || file.ends_with(".msc");
    here && !EVERYDAY.contains(&file)
}

impl Store {
    /// Places apps the store does not know yet. The first time everything is sorted by name and the system tools
    /// get a folder; later newcomers go to the end.
    pub fn merge(&mut self, apps: &[App], admin: &HashSet<String>) {
        let first = self.items.is_empty();
        let known: HashSet<String> = self
            .items
            .iter()
            .flat_map(|e| match e {
                Entry::App(t) => vec![t.clone()],
                Entry::Folder { apps, .. } => apps.clone(),
            })
            .collect();
        // The same program twice under one name, for example for all users and for this one.
        let file = |a: &App| id(&a.target).to_lowercase().rsplit('\\').next().unwrap_or("").to_string();
        let mut names: HashSet<(String, String)> =
            apps.iter().filter(|a| known.contains(&a.target)).map(|a| (a.folded.clone(), file(a))).collect();
        let mut new: Vec<&App> = apps.iter().filter(|a| !extra(a) && !known.contains(&a.target)).collect();
        new.sort_by(|a, b| a.folded.cmp(&b.folded).then_with(|| a.target.cmp(&b.target)));
        new.retain(|a| names.insert((a.folded.clone(), file(a))));
        let (tools, plain): (Vec<&App>, Vec<&App>) = new.into_iter().partition(|a| tool(a, admin));
        self.items.extend(plain.into_iter().map(|a| Entry::App(a.target.clone())));
        let tools: Vec<String> = tools.into_iter().map(|a| a.target.clone()).collect();
        if tools.is_empty() {
            return;
        }
        let folder = self.items.iter_mut().find_map(|e| match e {
            Entry::Folder { folder, apps } if folder == TOOLS => Some(apps),
            _ => None,
        });
        match folder {
            Some(f) => f.extend(tools),
            // Without the folder (the user dissolved it) they are ordinary apps.
            None if !first => self.items.extend(tools.into_iter().map(Entry::App)),
            None => self.items.push(Entry::Folder { folder: TOOLS.into(), apps: tools }),
        }
    }

    fn take(&mut self, target: &str) {
        for e in &mut self.items {
            if let Entry::Folder { apps, .. } = e {
                apps.retain(|a| a != target);
            }
        }
        self.items.retain(|e| !matches!(e, Entry::App(t) if t == target));
        self.tidy();
    }
    /// Empty folders go; one app is no folder.
    fn tidy(&mut self) {
        self.items.retain(|e| !matches!(e, Entry::Folder { apps, .. } if apps.is_empty()));
        for e in &mut self.items {
            if let Entry::Folder { apps, .. } = e
                && let [one] = apps.as_slice()
            {
                *e = Entry::App(one.clone());
            }
        }
    }
    fn index(&self, key: &Entry) -> Option<usize> {
        self.items.iter().position(|e| match (e, key) {
            (Entry::App(a), Entry::App(b)) => a == b,
            (Entry::Folder { folder: a, .. }, Entry::Folder { folder: b, .. }) => a == b,
            _ => false,
        })
    }
    /// Moves an app (also out of a folder) or a folder in front of or behind another entry of the grid.
    pub fn put(&mut self, what: &Entry, near: Option<&Entry>, after: bool) {
        if near == Some(what) {
            return;
        }
        let moved = match what {
            Entry::App(t) => {
                self.take(t);
                Entry::App(t.clone())
            }
            f => match self.index(f) {
                Some(i) => self.items.remove(i),
                None => return,
            },
        };
        let at = near.and_then(|n| self.index(n)).map_or(self.items.len(), |i| i + usize::from(after));
        self.items.insert(at, moved);
    }
    /// Puts an app into a folder, or makes a folder of two apps. Returns the folder's name.
    pub fn join(&mut self, app: &str, onto: &Entry, name: &str) -> Option<String> {
        if matches!(onto, Entry::App(t) if t == app) {
            return None;
        }
        match onto {
            Entry::Folder { folder, .. } => {
                let i = self.index(onto)?;
                let Entry::Folder { apps, .. } = &self.items[i] else { return None };
                if apps.iter().any(|a| a == app) {
                    return Some(folder.clone());
                }
                // In first, so the folder cannot be tidied away in between.
                if let Entry::Folder { apps, .. } = &mut self.items[i] {
                    apps.push(app.into());
                }
                self.items.retain(|e| !matches!(e, Entry::App(t) if t == app));
                for e in &mut self.items {
                    if let Entry::Folder { folder: f, apps } = e
                        && f != folder
                    {
                        apps.retain(|a| a != app);
                    }
                }
                self.tidy();
                Some(folder.clone())
            }
            Entry::App(t) => {
                self.take(app);
                let i = self.index(onto)?;
                let folder = self.free_name(name);
                self.items[i] = Entry::Folder { folder: folder.clone(), apps: vec![t.clone(), app.into()] };
                Some(folder)
            }
        }
    }
    /// Moves an app inside its folder.
    pub fn within(&mut self, name: &str, app: &str, near: &str, after: bool) {
        for e in &mut self.items {
            if let Entry::Folder { folder, apps } = e
                && folder == name
                && app != near
                && let Some(i) = apps.iter().position(|a| a == app)
            {
                let a = apps.remove(i);
                let at = apps.iter().position(|a| a == near).map_or(apps.len(), |k| k + usize::from(after));
                apps.insert(at, a);
            }
        }
    }
    /// Folders are told apart by name.
    fn free_name(&self, want: &str) -> String {
        let used = |n: &str| self.items.iter().any(|e| matches!(e, Entry::Folder { folder, .. } if folder == n));
        let base = if want.trim().is_empty() { "Folder" } else { want.trim() };
        (1..)
            .map(|i| if i == 1 { base.to_string() } else { format!("{base} {i}") })
            .find(|n| !used(n))
            .unwrap_or_default()
    }
    pub fn rename(&mut self, from: &str, to: &str) -> String {
        if to.trim().is_empty() || to.trim() == from {
            return from.into();
        }
        let name = self.free_name(to);
        for e in &mut self.items {
            if let Entry::Folder { folder, .. } = e
                && folder == from
            {
                *folder = name.clone();
                return name;
            }
        }
        from.into()
    }
    pub fn dissolve(&mut self, name: &str) {
        let Some(i) = self.items.iter().position(|e| matches!(e, Entry::Folder { folder, .. } if folder == name))
        else {
            return;
        };
        if let Entry::Folder { apps, .. } = self.items.remove(i) {
            self.items.splice(i..i, apps.into_iter().map(Entry::App));
        }
    }

    /// Two weeks halve the weight of a start.
    pub fn weight(&self, target: &str, today: u32) -> f32 {
        self.used.get(target).map_or(0.0, |(w, d)| w * 0.5f32.powf(today.saturating_sub(*d) as f32 / 14.0))
    }
    pub fn started(&mut self, target: &str, today: u32) {
        let w = self.weight(target, today) + 1.0;
        self.used.insert(target.into(), (w, today));
        if self.used.len() > 300 {
            let mut v: Vec<_> = self.used.keys().map(|k| (self.weight(k, today), k.clone())).collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, k) in v.into_iter().take(100) {
                self.used.remove(&k);
            }
        }
    }
    pub fn frequent(&self, n: usize, today: u32) -> Vec<String> {
        let mut v: Vec<(f32, &String)> = self
            .used
            .keys()
            .filter(|k| !self.hidden.contains(*k))
            .map(|k| (self.weight(k, today), k))
            .filter(|x| x.0 >= 0.5)
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        v.into_iter().take(n).map(|x| x.1.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub fn app(n: &str, target: &str) -> App {
        App { name: n.into(), folded: search_engine::fold::fold(n), target: format!("shell:AppsFolder\\{target}") }
    }
    fn none() -> HashSet<String> {
        HashSet::new()
    }
    fn a(t: &str) -> Entry {
        Entry::App(t.into())
    }
    fn f(n: &str, v: &[&str]) -> Entry {
        Entry::Folder { folder: n.into(), apps: v.iter().map(|s| s.to_string()).collect() }
    }
    fn store(v: Vec<Entry>) -> Store {
        Store { items: v, ..Default::default() }
    }

    #[test]
    fn sorts_out_what_is_no_program() {
        for (n, t) in [
            ("7-Zip Help", "{6D809377-6AF0-444B-8957-A3773F02200E}\\7-Zip\\7-zip.chm"),
            ("Git FAQs", "https://gitforwindows.org/faq"),
            ("Edit CPU-Z Config File", "{6D809377-6AF0-444B-8957-A3773F02200E}\\CPUID\\CPU-Z\\cpuz.ini"),
            ("Example Scripts", "{6D809377-6AF0-444B-8957-A3773F02200E}\\Inno\\Examples"),
            ("Uninstall Zoom", "zoom\\Installer.exe"),
        ] {
            assert!(extra(&app(n, t)), "{n}");
        }
        for (n, t) in [
            ("7-Zip File Manager", "{6D809377-6AF0-444B-8957-A3773F02200E}\\7-Zip\\7zFM.exe"),
            ("Discord", "com.squirrel.Discord.Discord"),
            ("Excel", "Microsoft.Office.EXCEL.EXE.15"),
            ("Photos", "Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            ("Firefox", "308046B0AF4A39CB"),
        ] {
            assert!(!extra(&app(n, t)) && !tool(&app(n, t), &none()), "{n}");
        }
        let sys = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\";
        assert!(tool(&app("Disk Cleanup", &format!("{sys}cleanmgr.exe")), &none()));
        assert!(tool(&app("Component Services", &format!("{sys}comexp.msc")), &none()));
        assert!(tool(&app("Event Viewer", "auto"), &HashSet::from(["event viewer".to_string()])));
        assert!(!tool(&app("Calculator", &format!("{sys}win32calc.exe")), &none()));
    }

    #[test]
    fn first_merge_sorts_later_ones_append() {
        let sys = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\";
        let mut apps = vec![
            app("Zoom", "z.exe"),
            app("Discord", "https://example.com/discord"),
            app("Discord", "com.discord"),
            app("Máy ảnh", "cam"),
            app("Disk Cleanup", &format!("{sys}cleanmgr.exe")),
            app("Event Viewer", &format!("{sys}eventvwr.msc")),
        ];
        let mut s = Store::default();
        s.merge(&apps, &none());
        let t = |x: &str| format!("shell:AppsFolder\\{x}");
        assert_eq!(s.items[..3], [a(&t("com.discord")), a(&t("cam")), a(&t("z.exe"))]);
        assert!(matches!(&s.items[3], Entry::Folder { folder, apps } if folder == TOOLS && apps.len() == 2));
        let before = s.clone();
        s.merge(&apps, &none());
        assert_eq!(s, before);
        apps.push(app("Anki", "anki"));
        s.merge(&apps, &none());
        assert_eq!(s.items.last(), Some(&a(&t("anki"))));
        // Missing for a while: the place is kept.
        s.merge(&apps[..1], &none());
        assert_eq!(s.items.len(), 5);
    }

    #[test]
    fn merging_twice_changes_nothing() {
        let apps = [app("Tool", "{A}\\x\\t.exe"), app("Tool", "{B}\\y\\t.exe"), app("Other", "o.exe")];
        let mut s = Store::default();
        s.merge(&apps, &none());
        let s2: Store = serde_json::from_str(&serde_json::to_string(&s).expect("json")).expect("back");
        let mut s3 = s2.clone();
        s3.merge(&apps, &none());
        assert_eq!(s3, s2);
        // Two different programs that share a name both stay.
        let mut t = Store::default();
        t.merge(&[app("Notes", "a\\notes.exe"), app("Notes", "b\\keep.exe")], &none());
        assert_eq!(t.items.len(), 2);
    }

    #[test]
    fn same_program_twice() {
        let mut s = Store::default();
        s.merge(&[app("Tool", "{A}\\x\\t.exe"), app("Tool", "{B}\\y\\t.exe"), app("Tool", "other.exe")], &none());
        assert_eq!(s.items.len(), 2);
    }

    #[test]
    fn reorder_and_folders() {
        let mut s = store(vec![a("1"), a("2"), a("3"), a("4")]);
        s.put(&a("4"), Some(&a("1")), false);
        assert_eq!(s.items, [a("4"), a("1"), a("2"), a("3")]);
        s.put(&a("4"), Some(&a("2")), true);
        assert_eq!(s.items, [a("1"), a("2"), a("4"), a("3")]);
        assert_eq!(s.join("3", &a("1"), "Work"), Some("Work".into()));
        assert_eq!(s.items, [f("Work", &["1", "3"]), a("2"), a("4")]);
        s.join("2", &f("Work", &[]), "");
        assert_eq!(s.items, [f("Work", &["1", "3", "2"]), a("4")]);
        // Dragged out again.
        s.put(&a("3"), Some(&a("4")), true);
        assert_eq!(s.items, [f("Work", &["1", "2"]), a("4"), a("3")]);
        s.put(&f("Work", &[]), Some(&a("3")), true);
        assert_eq!(s.items.last(), Some(&f("Work", &["1", "2"])));
        // The last but one leaves: no folder any more.
        s.put(&a("2"), None, false);
        assert_eq!(s.items, [a("4"), a("3"), a("1"), a("2")]);
        s.put(&a("2"), Some(&a("2")), true);
        assert_eq!(s.items.len(), 4);
        assert_eq!(s.join("4", &a("4"), "x"), None);
    }

    #[test]
    fn names_stay_unique() {
        let mut s = store(vec![f("A", &["1", "2"]), a("3"), a("4"), f("B", &["5", "6"])]);
        assert_eq!(s.join("3", &a("4"), "A"), Some("A 2".into()));
        assert_eq!(s.rename("A 2", "B"), "B 2");
        assert_eq!(s.rename("B", "  "), "B");
        s.dissolve("B 2");
        assert_eq!(s.items, [f("A", &["1", "2"]), a("4"), a("3"), f("B", &["5", "6"])]);
        s.within("A", "2", "1", false);
        assert_eq!(s.items[0], f("A", &["2", "1"]));
        s.within("A", "2", "1", true);
        assert_eq!(s.items[0], f("A", &["1", "2"]));
        // From one folder straight into another.
        s.join("1", &f("B", &[]), "");
        assert_eq!(s.items, [a("2"), a("4"), a("3"), f("B", &["5", "6", "1"])]);
    }

    #[test]
    fn frequent_fades() {
        let mut s = Store::default();
        for _ in 0..4 {
            s.started("old", 100);
        }
        s.started("new", 160);
        s.started("new", 160);
        assert_eq!(s.frequent(5, 160), ["new"]);
        assert_eq!(s.frequent(5, 100)[0], "old");
        s.hidden.insert("new".into());
        assert!(s.frequent(5, 160).is_empty());
    }

    #[test]
    fn file_format() {
        let mut s = store(vec![a("x"), f("Nhóm", &["y", "z"])]);
        s.started("x", 5);
        let j = serde_json::to_string(&s).expect("json");
        assert!(j.contains(r#"["x",{"folder":"Nhóm","apps":["y","z"]}]"#), "{j}");
        assert_eq!(serde_json::from_str::<Store>(&j).expect("back"), s);
        assert_eq!(serde_json::from_str::<Store>("{}").expect("empty"), Store::default());
    }
}
