//! Single-line text field model. Indices are byte offsets on char boundaries.

#[derive(Default, Debug, Clone)]
pub struct Edit {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
    /// Range of the uncommitted IME composition, part of `text` so it is searched while typing.
    pre: Option<(usize, usize)>,
    /// Earlier states for Ctrl+Z: (text, caret, anchor).
    undo: Vec<(String, usize, usize)>,
}

/// What a word is made of, as in Windows edit fields: letters and digits (and _), punctuation, or spaces. A word
/// ends where the kind changes, so "Báo_cáo-2024.docx" is "Báo_cáo", "-", "2024", ".", "docx".
#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Mark,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Mark
    }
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
        // One undo step per run of typing: a new step where a word starts or a selection is replaced.
        if self.pre.is_none() && (a != b || clean.chars().any(|c| class(c) != Class::Word) || self.undo.is_empty()) {
            self.remember();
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
    fn class_at(&self, at: usize) -> Option<Class> {
        self.text[at..].chars().next().map(class)
    }
    /// Start of the word before `at`, spaces before it skipped (Ctrl+Left).
    fn word_left_of(&self, mut at: usize) -> usize {
        while at > 0 && self.class_at(self.prev(at)) == Some(Class::Space) {
            at = self.prev(at);
        }
        let Some(k) = (at > 0).then(|| self.class_at(self.prev(at))).flatten() else { return at };
        while at > 0 && self.class_at(self.prev(at)) == Some(k) {
            at = self.prev(at);
        }
        at
    }
    /// Start of the next word after `at`, the spaces after this one skipped (Ctrl+Right).
    fn word_right_of(&self, mut at: usize) -> usize {
        if let Some(k) = self.class_at(at).filter(|k| *k != Class::Space) {
            while self.class_at(at) == Some(k) {
                at = self.next(at);
            }
        }
        while self.class_at(at) == Some(Class::Space) {
            at = self.next(at);
        }
        at
    }
    fn word_left(&self) -> usize {
        self.word_left_of(self.caret)
    }
    /// Selects the word at `at` (a double click): its letters, a run of punctuation, or a run of spaces.
    pub fn select_word(&mut self, at: usize) {
        let at = at.min(self.text.len());
        // At the end of the text, the word before it.
        let probe = if at == self.text.len() && at > 0 { self.prev(at) } else { at };
        let Some(k) = self.class_at(probe) else { return };
        let (mut a, mut b) = (probe, probe);
        while a > 0 && self.class_at(self.prev(a)) == Some(k) {
            a = self.prev(a);
        }
        while self.class_at(b) == Some(k) {
            b = self.next(b);
        }
        (self.anchor, self.caret) = (a, b);
    }
    pub fn word_left_move(&mut self, extend: bool) {
        let to = self.word_left();
        self.go(to, extend);
    }
    pub fn word_right_move(&mut self, extend: bool) {
        let to = self.word_right_of(self.caret);
        self.go(to, extend);
    }
    /// Ctrl+Delete: the rest of this word and the spaces after it.
    pub fn delete_word(&mut self) {
        let (a, b) = self.selection();
        if a == b { self.remove(a, self.word_right_of(a)) } else { self.remove(a, b) }
    }
    fn remember(&mut self) {
        if self.undo.last().is_some_and(|u| u.0 == self.text) {
            return;
        }
        self.undo.push((self.text.clone(), self.caret, self.anchor));
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
    }
    /// Ctrl+Z: back to before the last change.
    pub fn undo(&mut self) {
        self.pre = None;
        while let Some((t, c, a)) = self.undo.pop() {
            if t != self.text {
                (self.text, self.caret, self.anchor) = (t, c, a);
                return;
            }
        }
    }
    fn remove(&mut self, a: usize, b: usize) {
        if a < b && self.pre.is_none() {
            self.remember();
        }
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
    /// As in Windows edit fields: words end where letters, punctuation and spaces meet.
    #[test]
    fn words_move_select_and_delete() {
        let mut e = Edit::default();
        e.insert("Báo cáo-2024.docx");
        e.word_left_move(false);
        assert_eq!(&e.text[e.caret..], "docx");
        e.word_left_move(true);
        e.word_left_move(true);
        assert_eq!(e.selected(), "2024.");
        e.home(false);
        e.word_right_move(false);
        assert_eq!(&e.text[e.caret..], "cáo-2024.docx");
        e.word_right_move(true);
        assert_eq!(e.selected(), "cáo");
        // A double click on "2024" selects it, on the dot the dot, past the end the last word.
        e.select_word(e.text.find("2024").unwrap() + 1);
        assert_eq!(e.selected(), "2024");
        e.select_word(e.text.find('.').unwrap());
        assert_eq!(e.selected(), ".");
        e.select_word(e.text.len());
        assert_eq!(e.selected(), "docx");
        // Underscores belong to words, as in file names.
        let mut f = Edit::default();
        f.insert("bao_cao final");
        f.select_word(2);
        assert_eq!(f.selected(), "bao_cao");
        f.home(false);
        f.delete_word();
        assert_eq!(f.text, "final");
    }
    #[test]
    fn undo_steps() {
        let mut e = Edit::default();
        e.insert("hello");
        e.insert(" ");
        e.insert("world");
        e.undo();
        assert_eq!(e.text, "hello");
        e.select_all();
        e.insert("x");
        e.backspace(false);
        e.undo();
        assert_eq!(e.text, "x");
        e.undo();
        assert_eq!(e.text, "hello");
        e.undo();
        assert_eq!(e.text, "");
        e.undo();
        assert_eq!(e.text, "");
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
