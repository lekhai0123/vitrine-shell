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

/// Initials: "vsc" matches "visual studio code".
pub fn acronym(q: &Query, hay: &str) -> Option<i32> {
    if q.tokens.len() != 1 || q.folded.len() < 2 {
        return None;
    }
    let initials: String = hay
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|w| w.chars().next())
        .collect();
    initials.starts_with(&q.folded).then(|| 500 - hay.len().min(100) as i32 / 2)
}

/// Optimal string alignment distance, abandoned above `max`.
pub fn distance(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let w = b.len() + 1;
    let (mut p2, mut p1, mut cur) = (vec![0; w], (0..w).collect::<Vec<_>>(), vec![0; w]);
    for i in 1..=a.len() {
        cur[0] = i;
        let mut low = i;
        for j in 1..w {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (p1[j] + 1).min(cur[j - 1] + 1).min(p1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(p2[j - 2] + 1);
            }
            cur[j] = v;
            low = low.min(v);
        }
        if low > max {
            return None;
        }
        std::mem::swap(&mut p2, &mut p1);
        std::mem::swap(&mut p1, &mut cur);
    }
    (p1[w - 1] <= max).then_some(p1[w - 1])
}

/// One-typo tolerance per token of at least 4 letters; shorter tokens must match exactly.
pub fn typo(q: &Query, hay: &str) -> Option<i32> {
    let words: Vec<Vec<char>> =
        hay.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.chars().collect()).collect();
    let mut total = 0;
    for t in &q.tokens {
        if hay.contains(t.as_str()) {
            continue;
        }
        let tc: Vec<char> = t.chars().collect();
        if tc.len() < 4 {
            return None;
        }
        // Compare against the word and against word prefixes of similar length (typing in progress).
        let d = words
            .iter()
            .flat_map(|w| {
                let cut = (tc.len() + 1).min(w.len());
                [&w[..], &w[..cut], &w[..tc.len().min(w.len())], &w[..(tc.len() - 1).min(w.len())]]
            })
            .filter_map(|w| distance(&tc, w, 1))
            .min()?;
        total += d;
    }
    Some(250 - 50 * total as i32 - hay.len().min(120) as i32 / 2)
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
        let (exact, prefix, word, sub) =
            (s("report", "report.txt"), s("report", "reporting.txt"), s("report", "my report.txt"), s("report", "xreport.txt"));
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
