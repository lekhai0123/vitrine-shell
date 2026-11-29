//! Single-line text field model. Indices are byte offsets on char boundaries.

#[derive(Default, Debug, Clone)]
pub struct Edit {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
    /// Range of the uncommitted IME composition, part of `text` so it is searched while typing.
    pre: Option<(usize, usize)>,
}

impl Edit {
    pub fn selection(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }
    pub fn selected(&self) -> &str {
        let (a, b) = self.selection();
        &self.text[a..b]
    }
    pub fn insert(&mut self, s: &str) {
        let clean: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let (a, b) = self.selection();
        // Generous but bounded: pasted megabytes must not reach the search backends.
        if self.text.len() - (b - a) + clean.len() > 1000 {
            return;
        }
        self.text.replace_range(a..b, &clean);
        self.caret = a + clean.len();
        self.anchor = self.caret;
    }
    pub fn composing(&self) -> Option<(usize, usize)> {
        self.pre
    }
    /// Replaces the IME composition; empty text cancels it.
    pub fn compose(&mut self, s: &str) {
        if let Some((a, b)) = self.pre.take() {
            self.remove(a, b);
        }
        if s.is_empty() {
            return;
        }
        let a = self.selection().0;
        self.insert(s);
        if self.caret > a {
            self.pre = Some((a, self.caret));
        }
    }
    pub fn commit(&mut self, s: &str) {
        self.compose(s);
        self.pre = None;
    }
    fn prev(&self, at: usize) -> usize {
        self.text[..at].char_indices().next_back().map_or(0, |c| c.0)
    }
    fn next(&self, at: usize) -> usize {
        self.text[at..].chars().next().map_or(at, |c| at + c.len_utf8())
    }
    fn word_left(&self) -> usize {
        let t = self.text[..self.caret].trim_end();
        t.rfind(char::is_whitespace).map_or(0, |i| self.next(i))
    }
    fn remove(&mut self, a: usize, b: usize) {
        self.pre = None;
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
    }
    pub fn backspace(&mut self, word: bool) {
        let (a, b) = self.selection();
        match (a == b, word) {
            (false, _) => self.remove(a, b),
            (true, true) => self.remove(self.word_left(), b),
            (true, false) => self.remove(self.prev(a), b),
        }
    }
    pub fn delete(&mut self) {
        let (a, b) = self.selection();
        if a == b { self.remove(a, self.next(a)) } else { self.remove(a, b) }
    }
    fn go(&mut self, to: usize, extend: bool) {
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
    }
    pub fn left(&mut self, extend: bool) {
        let (a, b) = self.selection();
        let to = if a != b && !extend { a } else { self.prev(self.caret) };
        self.go(to, extend);
    }
    pub fn right(&mut self, extend: bool) {
        let (a, b) = self.selection();
        let to = if a != b && !extend { b } else { self.next(self.caret) };
        self.go(to, extend);
    }
    pub fn home(&mut self, extend: bool) {
        self.go(0, extend);
    }
    pub fn end(&mut self, extend: bool) {
        self.go(self.text.len(), extend);
    }
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
    }
}

/// Reassembles UTF-16 code units delivered one per WM_CHAR.
#[derive(Default)]
pub struct Utf16(Option<u16>);
impl Utf16 {
    pub fn push(&mut self, u: u16) -> Option<char> {
        match (self.0.take(), u) {
            (_, 0xD800..=0xDBFF) => {
                self.0 = Some(u);
                None
            }
            (Some(h), 0xDC00..=0xDFFF) => char::decode_utf16([h, u]).next()?.ok(),
            (None, 0xDC00..=0xDFFF) => None,
            (_, u) => char::from_u32(u as u32),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vietnamese_editing() {
        let mut e = Edit::default();
        e.insert("Báo cáo");
        e.left(false);
        e.backspace(false);
        assert_eq!(e.text, "Báo co");
        e.insert("á");
        e.end(false);
        e.backspace(true);
        assert_eq!(e.text, "Báo ");
        e.backspace(true);
        assert_eq!((e.text.as_str(), e.caret), ("", 0));
        e.backspace(false);
        e.delete();
    }
    /// Telex-style IMEs such as UniKey send backspaces followed by the composed letter.
    #[test]
    fn telex_replacement() {
        let mut e = Edit::default();
        e.insert("tieng vie");
        e.backspace(false);
        e.insert("ệ");
        e.insert("t");
        assert_eq!(e.text, "tieng việt");
    }
    #[test]
    fn ime_composition() {
        let mut e = Edit::default();
        e.insert("bao ");
        for s in ["c", "ca", "cao", "cáo"] {
            e.compose(s);
        }
        assert_eq!((e.text.as_str(), e.composing()), ("bao cáo", Some((4, "bao cáo".len()))));
        e.commit("cáo");
        assert_eq!((e.text.as_str(), e.composing()), ("bao cáo", None));
        e.compose("x");
        e.compose("");
        assert_eq!(e.text, "bao cáo");
        // Composition in the middle of the text.
        e.home(false);
        e.compose("đ");
        e.commit("đã ");
        assert_eq!(e.text, "đã bao cáo");
    }
    #[test]
    fn selection_ops() {
        let mut e = Edit::default();
        e.insert("hello world");
        e.select_all();
        assert_eq!(e.selected(), "hello world");
        e.insert("x\r\ny");
        assert_eq!(e.text, "x  y");
        e.home(false);
        e.right(true);
        e.delete();
        assert_eq!(e.text, "  y");
        e.insert(&"z".repeat(5000));
        assert!(e.text.len() < 100);
    }
    #[test]
    fn surrogates() {
        let mut u = Utf16::default();
        assert_eq!(u.push(0xD83D), None);
        assert_eq!(u.push(0xDE00), Some('😀'));
        assert_eq!(u.push(0xDC00), None);
        assert_eq!(u.push('a' as u16), Some('a'));
    }
}
