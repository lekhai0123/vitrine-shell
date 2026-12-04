//! Scoring of folded names. Higher is better; `None` = no match.
use crate::fold::fold;

pub struct Query {
    /// Lower-cased input with diacritics, for the accent bonus.
    pub raw: String,
    pub folded: String,
    pub tokens: Vec<String>,
}

impl Query {
    pub fn new(s: &str) -> Self {
        let raw = s.trim().to_lowercase();
        let folded = fold(&raw);
        let tokens = folded.split_whitespace().map(String::from).collect();
        Self { raw, folded, tokens }
    }
    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }
    /// Longest token: the most selective one to scan for.
    pub fn needle(&self) -> &str {
        self.tokens.iter().max_by_key(|t| t.len()).map(String::as_str).unwrap_or("")
    }
    pub fn has_accents(&self) -> bool {
        self.raw != self.folded
    }
}

fn word_start(hay: &str, at: usize) -> bool {
    hay[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
}

fn token(t: &str, hay: &str) -> Option<i32> {
    let mut best = None;
    for (at, _) in hay.match_indices(t) {
        let s = if at == 0 {
            800
        } else if word_start(hay, at) {
            600
        } else {
            400
        };
        best = best.max(Some(s));
        if s >= 600 {
            break;
        }
    }
    best
}

/// All tokens must occur.
pub fn score(q: &Query, hay: &str) -> Option<i32> {
    let mut sum = 0;
    for t in &q.tokens {
        sum += token(t, hay)?;
    }
    let mut s = sum / q.tokens.len().max(1) as i32;
    if hay == q.folded {
        s += 400;
    } else if hay.rsplit_once('.').is_some_and(|(stem, _)| stem == q.folded) {
        s += 350;
    } else if q.tokens.len() > 1 && hay.contains(&q.folded) {
        s += 100;
    }
    Some(s - (hay.len().min(120) as i32) / 2)
}

/// An application: its name, the initials of its name, or the name of its program ("cmd" finds Command Prompt).
pub fn app(q: &Query, a: &crate::sources::App) -> Option<i32> {
    let by_name = score(q, &a.folded).max(acronym(q, &a.folded));
    let by_program =
        if a.program.is_empty() { None } else { score(q, &a.program).map(|s| if a.direct { s } else { s - 200 }) };
    by_name.max(by_program)
}

/// Initials: "vsc" matches "visual studio code".
pub fn acronym(q: &Query, hay: &str) -> Option<i32> {
    if q.tokens.len() != 1 || q.folded.len() < 2 {
        return None;
    }
    let initials: String = hay.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
    initials.starts_with(&q.folded).then(|| 500 - hay.len().min(100) as i32 / 2)
}

const MAX_WORD: usize = 32;

/// Optimal string alignment distance, abandoned above `max`. Allocation free; long words never match.
pub fn distance(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max || a.len() >= MAX_WORD || b.len() >= MAX_WORD {
        return None;
    }
    let w = b.len() + 1;
    let mut rows = [[0u8; MAX_WORD + 1]; 3];
    for (j, v) in rows[0].iter_mut().enumerate() {
        *v = j as u8;
    }
    for i in 1..=a.len() {
        let (p1, p2, cur) = ((i + 2) % 3, (i + 1) % 3, i % 3);
        rows[cur][0] = i as u8;
        let mut low = i as u8;
        for j in 1..w {
            let cost = u8::from(a[i - 1] != b[j - 1]);
            let mut v = (rows[p1][j] + 1).min(rows[cur][j - 1] + 1).min(rows[p1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(rows[p2][j - 2] + 1);
            }
            rows[cur][j] = v;
            low = low.min(v);
        }
        if low as usize > max {
            return None;
        }
    }
    let d = rows[a.len() % 3][w - 1] as usize;
    (d <= max).then_some(d)
}

/// Typos are tolerated in words, not in numbers or short tokens.
pub fn typo_tolerant(t: &str) -> bool {
    t.chars().count() >= 4 && !t.bytes().any(|b| b.is_ascii_digit())
}

/// One-typo tolerance per tolerant token; other tokens must occur exactly.
pub fn typo(q: &Query, hay: &str) -> Option<i32> {
    // Cheap rejections first: this runs for every candidate row.
    if q.tokens.iter().any(|t| !typo_tolerant(t) && !hay.contains(t.as_str())) {
        return None;
    }
    let mut total = 0;
    for t in &q.tokens {
        if hay.contains(t.as_str()) {
            continue;
        }
        let mut tc = ['\0'; MAX_WORD];
        let mut n = 0;
        for c in t.chars() {
            if n == MAX_WORD {
                return None;
            }
            tc[n] = c;
            n += 1;
        }
        let tc = &tc[..n];
        let close = hay.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() + 1 >= n).any(|w| {
            // Only the first n+1 letters matter: longer words are matched by prefix.
            let mut wc = ['\0'; MAX_WORD];
            let mut k = 0;
            for c in w.chars().take((n + 1).min(MAX_WORD)) {
                wc[k] = c;
                k += 1;
            }
            (n - 1..=k).any(|len| len <= k && distance(tc, &wc[..len], 1).is_some())
        });
        if !close {
            return None;
        }
        total += 1;
    }
    Some(250 - 50 * total - hay.len().min(120) as i32 / 2)
}

/// Pieces of which at least one survives any single edit (including a transposition).
pub fn pieces(t: &str) -> Vec<String> {
    let c: Vec<char> = t.chars().collect();
    let n = if c.len() >= 6 { 3 } else { 2 };
    let (k, r) = (c.len() / n, c.len() % n);
    let mut out = vec![];
    let mut at = 0;
    for i in 0..n {
        let len = k + usize::from(i < r);
        out.push(c[at..at + len].iter().collect());
        at += len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(q: &str, h: &str) -> Option<i32> {
        score(&Query::new(q), &fold(h))
    }
    #[test]
    fn ordering() {
        let (exact, prefix, word, sub) = (
            s("report", "report.txt"),
            s("report", "reporting.txt"),
            s("report", "my report.txt"),
            s("report", "xreport.txt"),
        );
        assert!(exact > prefix && prefix > word && word > sub && sub.is_some());
        assert_eq!(s("report", "invoice"), None);
    }
    #[test]
    fn unaccented_finds_accented_and_tokens_are_and() {
        assert!(s("bao cao", "Báo cáo đồ án.docx").is_some());
        assert!(s("án báo", "Báo cáo đồ án.docx").is_some());
        assert!(s("bao xyz", "Báo cáo.docx").is_none());
    }
    #[test]
    fn typos() {
        let t = |q: &str, h: &str| typo(&Query::new(q), &fold(h)).is_some();
        assert!(t("reprot", "report.txt")); // transposition
        assert!(t("repoort", "report.txt")); // insertion
        assert!(t("reort", "report.txt")); // deletion
        assert!(t("repart", "report.txt")); // substitution
        assert!(t("docmuent", "document final.txt"));
        assert!(!t("invoice", "report.txt"));
        assert!(!t("abc", "abd"));
    }
    #[test]
    fn acronyms() {
        assert!(acronym(&Query::new("vsc"), "visual studio code").is_some());
        assert!(acronym(&Query::new("vsx"), "visual studio code").is_none());
    }
    /// The candidate filter must never lose a string the typo matcher would accept (length >= 6).
    #[test]
    fn pieces_cover_every_single_edit() {
        let word: Vec<char> = "document".chars().collect();
        let mut variants: Vec<Vec<char>> = vec![];
        for i in 0..word.len() {
            let mut d = word.clone();
            d.remove(i);
            variants.push(d);
            let mut s = word.clone();
            s[i] = 'z';
            variants.push(s);
            let mut n = word.clone();
            n.insert(i, 'z');
            variants.push(n);
            if i + 1 < word.len() {
                let mut t = word.clone();
                t.swap(i, i + 1);
                variants.push(t);
            }
        }
        for v in variants {
            let q: String = v.iter().collect();
            assert!(pieces(&q).iter().any(|p| "document".contains(p.as_str())), "{q}");
        }
    }
    #[test]
    fn distance_bounds() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(distance(&c("abcd"), &c("abdc"), 1), Some(1));
        assert_eq!(distance(&c("abcd"), &c("wxyz"), 2), None);
        assert_eq!(distance(&c(""), &c(""), 1), Some(0));
    }
}
