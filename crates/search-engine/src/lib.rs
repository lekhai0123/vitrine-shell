//! Search engine: calculator, applications, settings, local filename index, Windows Search.
//! Two workers with single-slot mailboxes: a new query replaces a pending one and cancels a running one.
pub mod calc;
pub mod crawl;
pub mod fold;
pub mod index;
pub mod score;
pub mod sources;

use crawl::{Change, Scope, Watcher};
use index::Index;
use platform_windows::{ComApartment, ms_since, qpc, wsearch::SystemIndex};
use score::Query;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Calc,
    App,
    Setting,
    File,
    Folder,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub kind: Kind,
    pub title: String,
    pub subtitle: String,
    /// Path, URI, shell item, or the calculator result.
    pub target: String,
    pub score: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Calculator, apps, settings, local index.
    Local,
    /// Windows Search.
    System,
}

pub struct Reply {
    pub generation: u64,
    pub part: Part,
    pub hits: Vec<Hit>,
    /// Time from `query()` to this reply.
    pub latency_ms: f64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub scope: Scope,
    pub use_windows_search: bool,
    pub use_local_index: bool,
    pub history: bool,
    /// Rebuild at startup when the stored index is older than this.
    pub max_age_s: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            scope: Scope::default(),
            use_windows_search: true,
            use_local_index: true,
            history: true,
            max_age_s: 3600,
        }
    }
}

#[derive(Default, Debug, Clone)]
pub struct Status {
    pub entries: usize,
    pub index_bytes: usize,
    pub delta: usize,
    pub building: bool,
    pub last_build_ms: Option<f64>,
    pub unreadable_dirs: usize,
    pub windows_search_error: Option<String>,
}

type Callback = Arc<dyn Fn(Reply) + Send + Sync>;

/// Newest-wins mailbox of capacity one.
struct Slot<T>(Mutex<Option<T>>, Condvar);
impl<T> Slot<T> {
    fn new() -> Self {
        Self(Mutex::new(None), Condvar::new())
    }
    fn put(&self, v: T) {
        *lock(&self.0) = Some(v);
        self.1.notify_one();
    }
    fn take(&self, stop: &AtomicBool) -> Option<T> {
        let mut g = lock(&self.0);
        loop {
            if stop.load(Acquire) {
                return None;
            }
            if let Some(v) = g.take() {
                return Some(v);
            }
            g = self.1.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// A poisoned lock only means another worker panicked; the data is plain and still usable.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Job {
    generation: u64,
    text: String,
    t0: f64,
    /// Files and folders only, and more of them: a search from the file manager.
    files: bool,
}

struct Shared {
    cfg: Config,
    dir: PathBuf,
    stop: AtomicBool,
    generation: AtomicU64,
    local: Slot<Job>,
    system: Slot<Job>,
    rebuild: Slot<()>,
    index: RwLock<Option<Arc<Index>>>,
    /// Files created since the index was built: (path, folded name).
    delta: Mutex<Vec<(PathBuf, String)>>,
    history: Mutex<HashMap<String, u32>>,
    status: Mutex<Status>,
}

const MAX_DELTA: usize = 20_000;
const RESULTS: usize = 40;
/// For the file manager, which shows a whole list.
const FILES: usize = 300;

pub struct Engine {
    s: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Engine {
    /// `dir` holds the index and history. `cb` runs on worker threads.
    pub fn start(cfg: Config, dir: &Path, cb: impl Fn(Reply) + Send + Sync + 'static) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let history = if cfg.history {
            std::fs::read(dir.join("history.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let s = Arc::new(Shared {
            cfg,
            dir: dir.into(),
            stop: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            local: Slot::new(),
            system: Slot::new(),
            rebuild: Slot::new(),
            index: RwLock::new(None),
            delta: Mutex::new(vec![]),
            history: Mutex::new(history),
            status: Mutex::new(Status::default()),
        });
        let cb: Callback = Arc::new(cb);
        let mut threads = vec![];
        let mut spawn = |name: &str, f: Box<dyn FnOnce() + Send>| -> std::io::Result<()> {
            threads.push(std::thread::Builder::new().name(name.into()).stack_size(512 << 10).spawn(f)?);
            Ok(())
        };
        let (a, c) = (s.clone(), cb.clone());
        spawn("search-local", Box::new(move || local(&a, &c)))?;
        if s.cfg.use_windows_search {
            let (a, c) = (s.clone(), cb);
            spawn("search-system", Box::new(move || system(&a, &c)))?;
        }
        if s.cfg.use_local_index {
            let a = s.clone();
            spawn("search-index", Box::new(move || indexer(&a)))?;
        }
        Ok(Self { s, threads })
    }

    /// Starts a query and cancels the previous one. Replies carry the returned generation.
    pub fn query(&self, text: &str) -> u64 {
        let generation = self.s.generation.fetch_add(1, AcqRel) + 1;
        let t0 = qpc();
        self.s.local.put(Job { generation, text: text.into(), t0, files: false });
        if self.s.cfg.use_windows_search {
            self.s.system.put(Job { generation, text: text.into(), t0, files: false });
        }
        generation
    }

    /// Like `query`, for files and folders only: other kinds are left out before the best are taken.
    pub fn query_files(&self, text: &str) -> u64 {
        let generation = self.s.generation.fetch_add(1, AcqRel) + 1;
        let t0 = qpc();
        self.s.local.put(Job { generation, text: text.into(), t0, files: true });
        if self.s.cfg.use_windows_search {
            self.s.system.put(Job { generation, text: text.into(), t0, files: true });
        }
        generation
    }

    /// Cancels outstanding work without starting a query.
    pub fn cancel(&self) {
        self.s.generation.fetch_add(1, AcqRel);
    }

    pub fn status(&self) -> Status {
        let mut st = lock(&self.s.status).clone();
        st.delta = lock(&self.s.delta).len();
        st
    }

    pub fn windows_search_enabled(&self) -> bool {
        self.s.cfg.use_windows_search
    }

    pub fn rebuild(&self) {
        self.s.rebuild.put(());
    }

    /// Remembers that the user opened `target`.
    pub fn used(&self, target: &str) {
        if !self.s.cfg.history {
            return;
        }
        let mut h = lock(&self.s.history);
        *h.entry(target.to_lowercase()).or_default() += 1;
        if h.len() > 500 {
            h.retain(|_, n| *n > 1);
        }
        if let Ok(b) = serde_json::to_vec(&*h) {
            let _ = std::fs::write(self.s.dir.join("history.json"), b);
        }
    }

    pub fn clear_history(&self) {
        lock(&self.s.history).clear();
        let _ = std::fs::remove_file(self.s.dir.join("history.json"));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.s.stop.store(true, Release);
        self.s.generation.fetch_add(1, AcqRel);
        // Taking each lock first closes the window between a worker's stop check and its wait.
        drop(lock(&self.s.local.0));
        drop(lock(&self.s.system.0));
        drop(lock(&self.s.rebuild.0));
        self.s.local.1.notify_all();
        self.s.system.1.notify_all();
        self.s.rebuild.1.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn boost(s: &Shared, hits: &mut [Hit]) {
    let h = lock(&s.history);
    if h.is_empty() {
        return;
    }
    for x in hits {
        if let Some(n) = h.get(&x.target.to_lowercase()) {
            x.score += ((1.0 + *n as f32).ln() * 60.0).min(240.0) as i32;
        }
    }
}

/// Orders, drops vanished files and fills in folder kinds, stopping once `n` survive.
fn settle(s: &Shared, mut hits: Vec<Hit>, n: usize, cancelled: &dyn Fn() -> bool) -> Vec<Hit> {
    boost(s, &mut hits);
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.target.len().cmp(&b.target.len())));
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for mut h in hits {
        if out.len() >= n || cancelled() {
            break;
        }
        if !seen.insert(h.target.to_lowercase()) {
            continue;
        }
        if matches!(h.kind, Kind::File | Kind::Folder) {
            // symlink_metadata: never touches link targets, which may be offline shares.
            match std::fs::symlink_metadata(&h.target) {
                Ok(m) => h.kind = if m.is_dir() { Kind::Folder } else { Kind::File },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {}
            }
        }
        out.push(h);
    }
    out
}

/// Merges replies of one generation for display.
pub fn merge(parts: &[Vec<Hit>], n: usize) -> Vec<Hit> {
    let mut all: Vec<Hit> = parts.iter().flatten().cloned().collect();
    all.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.target.len().cmp(&b.target.len())));
    let mut seen = std::collections::HashSet::new();
    all.retain(|h| seen.insert(h.target.to_lowercase()));
    all.truncate(n);
    all
}

fn local(s: &Shared, cb: &Callback) {
    let com = ComApartment::new(COINIT_APARTMENTTHREADED);
    let mut apps: (Instant, Vec<sources::App>) = (Instant::now(), vec![]);
    if com.is_ok() {
        apps.1 = sources::apps().unwrap_or_default();
    }
    let settings: Vec<String> = sources::SETTINGS.iter().map(|x| fold::fold(x.0)).collect();
    let words: Vec<String> = sources::SETTINGS.iter().map(|x| fold::fold(x.1)).collect();
    while let Some(j) = s.local.take(&s.stop) {
        if com.is_ok() && apps.0.elapsed() > Duration::from_secs(600) {
            apps = (Instant::now(), sources::apps().unwrap_or(apps.1));
        }
        let cancelled = || s.generation.load(Acquire) != j.generation;
        let q = Query::new(&j.text);
        let mut hits = vec![];
        let n = if j.files { FILES } else { RESULTS };
        if !q.is_empty() && !j.files {
            if let Some(v) = calc::eval(&j.text) {
                let r = calc::format(v);
                hits.push(Hit {
                    kind: Kind::Calc,
                    title: r.clone(),
                    subtitle: j.text.trim().into(),
                    target: r,
                    score: 5000,
                });
            }
            for a in &apps.1 {
                let sc = score::app(&q, a)
                    .map(|x| x + 250)
                    .or_else(|| score::typo(&q, &a.folded))
                    // Equal matches: the shorter name is the closer one ("Command Prompt" before "Command Palette").
                    .map(|x| x - (a.folded.len().min(60) as i32) / 4);
                if let Some(score) = sc {
                    hits.push(Hit {
                        kind: Kind::App,
                        title: a.name.clone(),
                        subtitle: "Application".into(),
                        target: a.target.clone(),
                        score,
                    });
                }
            }
            for (i, x) in sources::SETTINGS.iter().enumerate() {
                let sc = score::score(&q, &settings[i])
                    .map(|v| v + 100)
                    .or_else(|| score::score(&q, &words[i]).map(|v| v - 150));
                if let Some(score) = sc {
                    hits.push(Hit {
                        kind: Kind::Setting,
                        title: x.0.into(),
                        subtitle: "Settings".into(),
                        target: x.2.into(),
                        score,
                    });
                }
            }
        }
        if !q.is_empty() {
            let idx = s.index.read().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(i) = idx {
                for m in i.search(&q, n * 4, &cancelled) {
                    hits.push(sources::file_hit(&i.path(m.id).to_string_lossy(), m.score));
                }
            }
            for (p, f) in lock(&s.delta).iter() {
                if let Some(sc) = score::score(&q, f) {
                    hits.push(sources::file_hit(&p.to_string_lossy(), sc));
                }
            }
        }
        let hits = settle(s, hits, n, &cancelled);
        if !cancelled() {
            cb(Reply { generation: j.generation, part: Part::Local, hits, latency_ms: ms_since(j.t0) });
        }
    }
}

fn system(s: &Shared, cb: &Callback) {
    let Ok(_com) = ComApartment::new(COINIT_MULTITHREADED) else { return };
    let mut conn: Option<SystemIndex> = None;
    while let Some(j) = s.system.take(&s.stop) {
        let cancelled = || s.generation.load(Acquire) != j.generation;
        let q = Query::new(&j.text);
        let mut hits = vec![];
        if !q.is_empty() {
            if conn.is_none() {
                match SystemIndex::open() {
                    Ok(c) => conn = Some(c),
                    Err(e) => lock(&s.status).windows_search_error = Some(e.to_string()),
                }
            }
            if let Some(c) = &conn {
                match sources::indexed(c, &q, &cancelled) {
                    Ok(h) => {
                        hits = h;
                        lock(&s.status).windows_search_error = None;
                    }
                    Err(e) => {
                        // Service restarted or stopped: reconnect on the next query.
                        lock(&s.status).windows_search_error = Some(e.to_string());
                        conn = None;
                    }
                }
            }
        }
        let hits = settle(s, hits, if j.files { FILES } else { RESULTS }, &cancelled);
        if !cancelled() {
            cb(Reply { generation: j.generation, part: Part::System, hits, latency_ms: ms_since(j.t0) });
        }
    }
}

fn index_files(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let g = n.strip_prefix("index-")?.strip_suffix(".bin")?.parse().ok()?;
            Some((g, e.path()))
        })
        .collect();
    v.sort();
    v
}

fn set_index(s: &Shared, i: Option<Arc<Index>>) {
    if let Some(i) = &i {
        let mut st = lock(&s.status);
        st.entries = i.len();
        st.index_bytes = i.file_size();
    }
    *s.index.write().unwrap_or_else(|e| e.into_inner()) = i;
}

fn scope_key(c: &Scope) -> String {
    serde_json::to_string(c).unwrap_or_default()
}

fn indexer(s: &Arc<Shared>) {
    let stamp = s.dir.join("scope.json");
    let mut fresh = false;
    let same_scope = std::fs::read_to_string(&stamp).is_ok_and(|x| x == scope_key(&s.cfg.scope));
    if let Some((_, p)) = index_files(&s.dir).last()
        && same_scope
    {
        // A damaged file is simply not used; the rebuild below replaces it.
        if let Ok(i) = Index::open(p) {
            set_index(s, Some(Arc::new(i)));
            let age = std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok());
            fresh = age.is_some_and(|a| a.as_secs() < s.cfg.max_age_s);
        }
    }
    let w = s.clone();
    let _watch = Watcher::start(&s.cfg.scope.roots, &s.cfg.scope.exclude_names, move |c| match c {
        Change::Added(p) => {
            let f = fold::fold(&p.file_name().unwrap_or_default().to_string_lossy());
            let mut d = lock(&w.delta);
            d.push((p, f));
            let full = d.len() == MAX_DELTA;
            if d.len() > MAX_DELTA {
                d.truncate(MAX_DELTA);
            }
            drop(d);
            if full {
                w.rebuild.put(());
            }
        }
        Change::Lost => w.rebuild.put(()),
    });
    if !fresh {
        s.rebuild.put(());
    }
    let mut last = None::<Instant>;
    while s.rebuild.take(&s.stop).is_some() {
        // Throttle: at most one rebuild per minute, but stay responsive to shutdown.
        while last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            if s.stop.load(Acquire) {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        last = Some(Instant::now());
        lock(&s.status).building = true;
        let t = qpc();
        let keep_from = lock(&s.delta).len();
        if let Some((b, denied)) = crawl::crawl(&s.cfg.scope, true, &s.stop) {
            let g = index_files(&s.dir).last().map_or(1, |x| x.0 + 1);
            let p = s.dir.join(format!("index-{g}.bin"));
            let opened = b.write(&p).and_then(|()| Index::open(&p));
            if let Ok(i) = opened {
                set_index(s, Some(Arc::new(i)));
                let _ = std::fs::write(&stamp, scope_key(&s.cfg.scope));
                let mut d = lock(&s.delta);
                let k = keep_from.min(d.len());
                d.drain(..k);
                drop(d);
                for (og, op) in index_files(&s.dir) {
                    if og < g {
                        // Fails while still mapped by a running query; retried at the next rebuild.
                        let _ = std::fs::remove_file(op);
                    }
                }
            }
            let mut st = lock(&s.status);
            st.last_build_ms = Some(ms_since(t));
            st.unreadable_dirs = denied;
        }
        lock(&s.status).building = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    struct Rig {
        dir: PathBuf,
        data: PathBuf,
        cfg: Config,
    }
    impl Rig {
        fn new(tag: &str) -> Self {
            let base = std::env::temp_dir().join(format!("vitrine-eng-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (dir, data) = (base.join("state"), base.join("data"));
            std::fs::create_dir_all(&data).unwrap();
            let scope = Scope { roots: vec![data.clone()], exclude_names: vec![], max_entries: 1000 };
            let cfg = Config { scope, use_windows_search: false, history: true, ..Config::default() };
            Self { dir, data, cfg }
        }
        fn start(&self) -> (Engine, Receiver<Reply>) {
            let (tx, rx) = channel();
            let tx = Mutex::new(tx);
            let e = Engine::start(self.cfg.clone(), &self.dir, move |r| {
                let _ = lock(&tx).send(r);
            })
            .unwrap();
            (e, rx)
        }
    }
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.dir.parent().unwrap());
        }
    }
    fn ready(e: &Engine) {
        let t = Instant::now();
        while e.status().entries == 0 || e.status().building {
            assert!(t.elapsed() < Duration::from_secs(20), "{:?}", e.status());
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn ask(e: &Engine, rx: &Receiver<Reply>, q: &str) -> Vec<String> {
        let g = e.query(q);
        loop {
            let r = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if r.generation == g {
                return r
                    .hits
                    .into_iter()
                    .filter(|h| matches!(h.kind, Kind::File | Kind::Folder))
                    .map(|h| h.title)
                    .collect();
            }
        }
    }

    #[test]
    fn index_lifecycle() {
        let r = Rig::new("life");
        std::fs::write(r.data.join("Báo cáo zq.txt"), "").unwrap();
        let (e, rx) = r.start();
        ready(&e);
        assert_eq!(ask(&e, &rx, "bao cao zq"), ["Báo cáo zq.txt"]);
        // Created after the build: delivered by notification.
        std::fs::write(r.data.join("zqnew.txt"), "").unwrap();
        let t = Instant::now();
        while ask(&e, &rx, "zqnew").is_empty() {
            assert!(t.elapsed() < Duration::from_secs(5), "new file never appeared");
        }
        // Deleted files never show up.
        std::fs::remove_file(r.data.join("zqnew.txt")).unwrap();
        assert!(ask(&e, &rx, "zqnew").is_empty());
        drop(e);
        // Persistence: the second start answers from disk without crawling.
        let (e, rx) = r.start();
        let t = Instant::now();
        while e.status().entries == 0 {
            assert!(t.elapsed() < Duration::from_secs(5));
        }
        assert!(e.status().last_build_ms.is_none());
        assert_eq!(ask(&e, &rx, "bao cao zq"), ["Báo cáo zq.txt"]);
        drop(e);
        // Corruption: detected and rebuilt.
        let (_, p) = index_files(&r.dir).pop().unwrap();
        let mut b = std::fs::read(&p).unwrap();
        let n = b.len();
        b[n - 3] ^= 0xFF;
        std::fs::write(&p, b).unwrap();
        let (e, rx) = r.start();
        ready(&e);
        assert!(e.status().last_build_ms.is_some());
        assert_eq!(ask(&e, &rx, "bao cao zq"), ["Báo cáo zq.txt"]);
    }

    #[test]
    fn rapid_typing_only_answers_the_last_query() {
        let r = Rig::new("rapid");
        std::fs::write(r.data.join("zqfinal.txt"), "").unwrap();
        let (e, rx) = r.start();
        ready(&e);
        let mut last = 0;
        for i in 1..=7 {
            last = e.query(&"zqfinal"[..i]);
        }
        let mut seen = vec![];
        while let Ok(x) = rx.recv_timeout(Duration::from_millis(500)) {
            seen.push(x.generation);
        }
        assert_eq!(seen.last(), Some(&last));
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn history_boost_and_opt_out() {
        let mut r = Rig::new("hist");
        for n in ["zq a.txt", "zq b.txt"] {
            std::fs::write(r.data.join(n), "").unwrap();
        }
        let (e, rx) = r.start();
        ready(&e);
        assert_eq!(ask(&e, &rx, "zq")[0], "zq a.txt");
        e.used(&r.data.join("zq b.txt").to_string_lossy());
        assert_eq!(ask(&e, &rx, "zq")[0], "zq b.txt");
        e.clear_history();
        assert_eq!(ask(&e, &rx, "zq")[0], "zq a.txt");
        drop(e);
        r.cfg.history = false;
        let (e, _rx) = r.start();
        e.used("x");
        assert!(!r.dir.join("history.json").exists());
    }

    #[test]
    fn calculator_and_settings_are_local() {
        let r = Rig::new("calc");
        let (e, rx) = r.start();
        let g = e.query("2+3*4");
        let x = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!((x.generation, x.hits[0].kind, x.hits[0].target.as_str()), (g, Kind::Calc, "14"));
        e.query("hinh nen");
        let x = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(x.hits.iter().any(|h| h.target == "ms-settings:personalization-background"));
    }

    #[test]
    fn drop_is_prompt() {
        let r = Rig::new("drop");
        let (e, _rx) = r.start();
        let t = Instant::now();
        drop(e);
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
