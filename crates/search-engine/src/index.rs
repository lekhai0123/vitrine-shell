//! Immutable filename index in one memory-mapped file: pages are file-backed, so the OS may evict
//! them and they do not count as private memory.
//!
//! Layout (little endian): header, parent[n], orig_off[n+1], fold_off[n+1], orig bytes, fold bytes.
//! Fold rows end with '\n', which folding removes from names, so one SIMD substring scan over the
//! blob finds candidates for every row at once. Roots store their full path and parent ROOT.
use crate::fold::fold_into;
use crate::score::{Query, pieces, score, typo};
use memchr::memmem;
use memmap2::Mmap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"VTRIDX02";
const HEADER: usize = 64;
const DIR: u32 = 1 << 31;
pub const ROOT: u32 = DIR - 1;

fn corrupt(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}

/// Word-wise FNV-style hash; detects truncation and bit rot, not tampering.
fn hash(parts: &[&[u8]]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for p in parts {
        let (w, tail) = p.as_chunks::<8>();
        for c in w {
            h = (h ^ u64::from_le_bytes(*c)).wrapping_mul(0x100_0000_01b3).rotate_left(5);
        }
        for b in tail {
            h = (h ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}

#[derive(Default)]
pub struct Builder {
    parent: Vec<u32>,
    orig_off: Vec<u32>,
    fold_off: Vec<u32>,
    orig: Vec<u8>,
    fold: String,
}

impl Builder {
    /// Returns the new row id, or `None` when the format's 32-bit limits are reached.
    pub fn push(&mut self, name: &str, parent: u32, dir: bool) -> Option<u32> {
        let id = self.parent.len() as u32;
        if id >= ROOT || self.orig.len() + self.fold.len() > u32::MAX as usize - (1 << 20) {
            return None;
        }
        self.parent.push(parent | if dir { DIR } else { 0 });
        self.orig_off.push(self.orig.len() as u32);
        self.fold_off.push(self.fold.len() as u32);
        self.orig.extend_from_slice(name.as_bytes());
        fold_into(name, &mut self.fold);
        self.fold.push('\n');
        Some(id)
    }
    pub fn len(&self) -> usize {
        self.parent.len()
    }
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// Writes to a temporary sibling, then renames: readers never see a partial file.
    pub fn write(mut self, path: &Path) -> io::Result<()> {
        self.orig_off.push(self.orig.len() as u32);
        self.fold_off.push(self.fold.len() as u32);
        let raw = |v: &[u32]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let (p, o, f) = (raw(&self.parent), raw(&self.orig_off), raw(&self.fold_off));
        let h = hash(&[&p, &o, &f, &self.orig, self.fold.as_bytes()]);
        let mut head = [0u8; HEADER];
        head[..8].copy_from_slice(MAGIC);
        head[8..16].copy_from_slice(&(self.parent.len() as u64).to_le_bytes());
        head[16..24].copy_from_slice(&(self.orig.len() as u64).to_le_bytes());
        head[24..32].copy_from_slice(&(self.fold.len() as u64).to_le_bytes());
        head[32..40].copy_from_slice(&h.to_le_bytes());
        let tmp = path.with_extension("tmp");
        let mut w = BufWriter::new(File::create(&tmp)?);
        for part in [&head[..], &p, &o, &f, &self.orig, self.fold.as_bytes()] {
            w.write_all(part)?;
        }
        w.into_inner().map_err(io::IntoInnerError::into_error)?.sync_all()?;
        std::fs::rename(tmp, path)
    }
}

pub struct Index {
    map: Mmap,
    n: usize,
    orig_len: usize,
    fold_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Match {
    pub score: i32,
    pub id: u32,
}

impl Index {
    /// Validates structure and checksum; any mismatch is an error so the caller rebuilds.
    pub fn open(path: &Path) -> io::Result<Self> {
        let f = File::open(path)?;
        // SAFETY: files are written once under a unique name and never modified in place.
        let map = unsafe { Mmap::map(&f)? };
        if map.len() < HEADER || &map[..8] != MAGIC {
            return Err(corrupt("bad magic"));
        }
        let u = |at: usize| u64::from_le_bytes(map[at..at + 8].try_into().unwrap_or_default()) as usize;
        let (n, orig_len, fold_len, h) = (u(8), u(16), u(24), u(32) as u64);
        let arrays = n.checked_mul(12).and_then(|x| x.checked_add(8)).ok_or_else(|| corrupt("count"))?;
        let want = HEADER.checked_add(arrays).and_then(|x| x.checked_add(orig_len)).and_then(|x| x.checked_add(fold_len));
        if want != Some(map.len()) {
            return Err(corrupt("length"));
        }
        let me = Self { map, n, orig_len, fold_len };
        let b = HEADER;
        let parts = [
            &me.map[b..b + 4 * n],
            &me.map[b + 4 * n..b + 8 * n + 4],
            &me.map[b + 8 * n + 4..b + arrays],
            me.orig(),
            me.fold_bytes(),
        ];
        if hash(&parts) != h {
            return Err(corrupt("checksum"));
        }
        Ok(me)
    }
    pub fn len(&self) -> usize {
        self.n
    }
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
    pub fn file_size(&self) -> usize {
        self.map.len()
    }
    fn u32s(&self, at: usize, len: usize) -> &[u32] {
        // SAFETY: mapping is page aligned, `at` is a multiple of 4, range checked by `open`.
        unsafe { std::slice::from_raw_parts(self.map.as_ptr().add(at).cast(), len) }
    }
    fn parents(&self) -> &[u32] {
        self.u32s(HEADER, self.n)
    }
    fn orig_off(&self) -> &[u32] {
        self.u32s(HEADER + 4 * self.n, self.n + 1)
    }
    fn fold_off(&self) -> &[u32] {
        self.u32s(HEADER + 8 * self.n + 4, self.n + 1)
    }
    fn orig(&self) -> &[u8] {
        let at = HEADER + 12 * self.n + 8;
        &self.map[at..at + self.orig_len]
    }
    fn fold_bytes(&self) -> &[u8] {
        let at = HEADER + 12 * self.n + 8 + self.orig_len;
        &self.map[at..at + self.fold_len]
    }
    pub fn name(&self, id: u32) -> &str {
        let (o, i) = (self.orig_off(), id as usize);
        std::str::from_utf8(&self.orig()[o[i] as usize..o[i + 1] as usize]).unwrap_or("")
    }
    fn folded(&self, id: usize) -> &str {
        let f = self.fold_off();
        std::str::from_utf8(&self.fold_bytes()[f[id] as usize..f[id + 1] as usize - 1]).unwrap_or("")
    }
    pub fn is_dir(&self, id: u32) -> bool {
        self.parents()[id as usize] & DIR != 0
    }
    pub fn path(&self, id: u32) -> PathBuf {
        let mut chain = vec![id];
        let mut cur = self.parents()[id as usize] & !DIR;
        // A parent always precedes its children, which also bounds the walk.
        while cur != ROOT && cur < chain[chain.len() - 1] {
            chain.push(cur);
            cur = self.parents()[cur as usize] & !DIR;
        }
        chain.iter().rev().map(|i| self.name(*i)).collect()
    }

    /// Visits each row containing `needle` once, in row order.
    fn rows(&self, needle: &str, mut f: impl FnMut(usize) -> bool) {
        let (blob, off) = (self.fold_bytes(), self.fold_off());
        let finder = memmem::Finder::new(needle);
        let (mut at, mut row) = (0, 0);
        while let Some(p) = finder.find(&blob[at..]) {
            let pos = (at + p) as u32;
            row += off[row..].partition_point(|o| *o <= pos) - 1;
            if !f(row) {
                return;
            }
            row += 1;
            if row >= self.n {
                return;
            }
            at = off[row] as usize;
        }
    }

    /// Best `limit` rows, best first. `cancelled` is polled every few thousand candidates.
    pub fn search(&self, q: &Query, limit: usize, cancelled: &dyn Fn() -> bool) -> Vec<Match> {
        if q.is_empty() || self.n == 0 {
            return vec![];
        }
        let mut top = Top::new(limit);
        let mut seen = 0u32;
        let accents = q.has_accents();
        self.rows(q.needle(), |r| {
            seen += 1;
            if seen.is_multiple_of(4096) && cancelled() {
                return false;
            }
            if let Some(mut s) = score(q, self.folded(r)) {
                if accents && self.name(r as u32).to_lowercase().contains(&q.raw) {
                    s += 150;
                }
                top.push(Match { score: s, id: r as u32 });
            }
            true
        });
        if top.v.is_empty() && !cancelled() {
            self.typos(q, &mut top, cancelled);
        }
        top.finish()
    }

    fn typos(&self, q: &Query, top: &mut Top, cancelled: &dyn Fn() -> bool) {
        let needle = q.needle();
        if needle.chars().count() < 4 {
            return;
        }
        let mut done = std::collections::HashSet::new();
        let mut seen = 0u32;
        for p in pieces(needle) {
            self.rows(&p, |r| {
                seen += 1;
                if seen.is_multiple_of(1024) && cancelled() {
                    return false;
                }
                if done.insert(r)
                    && let Some(s) = typo(q, self.folded(r))
                {
                    top.push(Match { score: s, id: r as u32 });
                }
                true
            });
        }
    }
}

/// Bounded best-k collection; ties resolve to the earlier row so results are deterministic.
struct Top {
    k: usize,
    v: Vec<Match>,
    floor: i32,
}
impl Top {
    fn new(k: usize) -> Self {
        Self { k, v: Vec::with_capacity(k * 2 + 1), floor: i32::MIN }
    }
    fn push(&mut self, m: Match) {
        if m.score < self.floor {
            return;
        }
        self.v.push(m);
        if self.v.len() >= self.k * 2 {
            self.shrink();
        }
    }
    fn shrink(&mut self) {
        self.v.sort_by_key(|m| (std::cmp::Reverse(m.score), m.id));
        self.v.truncate(self.k);
        if self.v.len() == self.k {
            self.floor = self.v.last().map_or(i32::MIN, |m| m.score);
        }
    }
    fn finish(mut self) -> Vec<Match> {
        self.shrink();
        self.v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn build(tag: &str, names: &[&str]) -> (Tmp, Index) {
        let p = std::env::temp_dir().join(format!("vitrine-idx-{tag}-{}.bin", std::process::id()));
        let mut b = Builder::default();
        let root = b.push("C:\\r", ROOT, true).unwrap();
        for n in names {
            b.push(n, root, false).unwrap();
        }
        b.write(&p).unwrap();
        let i = Index::open(&p).unwrap();
        (Tmp(p), i)
    }
    fn find(i: &Index, q: &str) -> Vec<String> {
        i.search(&Query::new(q), 50, &|| false).iter().map(|m| i.name(m.id).to_string()).collect()
    }

    #[test]
    fn finds_first_middle_and_last_rows() {
        let (_t, i) = build("pos", &["alpha.txt", "beta.txt", "Báo cáo.docx", "zeta"]);
        assert_eq!(find(&i, "alpha"), ["alpha.txt"]);
        assert_eq!(find(&i, "bao cao"), ["Báo cáo.docx"]);
        assert_eq!(find(&i, "zeta"), ["zeta"]);
        assert!(find(&i, "nothing").is_empty());
    }
    #[test]
    fn match_never_spans_rows() {
        let (_t, i) = build("span", &["abc", "def"]);
        assert!(find(&i, "bcde").is_empty());
    }
    #[test]
    fn accent_preference() {
        let (_t, i) = build("acc", &["bao cao.txt", "báo cáo.txt"]);
        assert_eq!(find(&i, "báo cáo")[0], "báo cáo.txt");
        assert_eq!(find(&i, "bao cao").len(), 2);
    }
    #[test]
    fn typo_only_when_nothing_else() {
        let (_t, i) = build("typo", &["document.txt", "other.txt"]);
        assert_eq!(find(&i, "docmuent"), ["document.txt"]);
    }
    #[test]
    fn paths_are_rebuilt() {
        let p = std::env::temp_dir().join(format!("vitrine-idx-path-{}.bin", std::process::id()));
        let _t = Tmp(p.clone());
        let mut b = Builder::default();
        let r = b.push("D:\\", ROOT, true).unwrap();
        let d = b.push("sub", r, true).unwrap();
        let f = b.push("x.txt", d, false).unwrap();
        b.write(&p).unwrap();
        let i = Index::open(&p).unwrap();
        assert_eq!(i.path(f), PathBuf::from("D:\\sub\\x.txt"));
        assert!(i.is_dir(d) && !i.is_dir(f));
    }
    #[test]
    fn corruption_is_detected() {
        let (t, i) = build("bad", &["alpha.txt", "beta.txt"]);
        drop(i);
        let good = std::fs::read(&t.0).unwrap();
        for at in [0, 9, 40, 70, good.len() - 1] {
            let mut b = good.clone();
            b[at] ^= 0x55;
            std::fs::write(&t.0, &b).unwrap();
            // Bytes 40..64 are reserved padding.
            assert_eq!(Index::open(&t.0).is_ok(), at == 40, "byte {at}");
        }
        std::fs::write(&t.0, &good[..good.len() / 2]).unwrap();
        assert!(Index::open(&t.0).is_err());
        std::fs::write(&t.0, b"").unwrap();
        assert!(Index::open(&t.0).is_err());
    }
    #[test]
    fn limit_keeps_the_best() {
        let names: Vec<String> = (0..500).map(|n| format!("xx report {n}.txt")).chain(["report".into()]).collect();
        let (_t, i) = build("lim", &names.iter().map(String::as_str).collect::<Vec<_>>());
        let r = i.search(&Query::new("report"), 10, &|| false);
        assert_eq!(r.len(), 10);
        assert_eq!(i.name(r[0].id), "report");
    }
    #[test]
    fn cancellation_stops_early() {
        let names: Vec<String> = (0..20_000).map(|n| format!("report {n}")).collect();
        let (_t, i) = build("cancel", &names.iter().map(String::as_str).collect::<Vec<_>>());
        let r = i.search(&Query::new("report"), 100_000, &|| true);
        assert!(r.len() < 20_000);
    }
}
