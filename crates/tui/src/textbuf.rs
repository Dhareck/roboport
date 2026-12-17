//! Minimal editable text with a cursor

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

#[derive(Default, Clone)]
pub struct TextBuf {
    pub text: String,
    /// Byte index, always on a char boundary
    pub cursor: usize,
    pub multiline: bool,
}

impl TextBuf {
    pub fn new(text: &str, multiline: bool) -> Self {
        Self { text: text.into(), cursor: text.len(), multiline }
    }

    pub fn set(&mut self, text: &str) {
        self.text = if self.multiline { text.into() } else { text.replace('\n', " ") };
        self.cursor = self.text.len();
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    pub fn insert(&mut self, s: &str) {
        let s = if self.multiline { s.to_owned() } else { s.replace(['\n', '\r'], " ") };
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    /// Returns true when the key changed or moved something
    pub fn key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('u') if ctrl => {
                let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                self.text.replace_range(start..self.cursor, "");
                self.cursor = start;
            }
            KeyCode::Char('w') if ctrl => self.delete_word(),
            KeyCode::Backspace if ctrl || alt => self.delete_word(),
            KeyCode::Char('a') if ctrl => self.cursor = self.line_start(),
            KeyCode::Char('e') if ctrl => self.cursor = self.line_end(),
            KeyCode::Char(c) if !ctrl => {
                let mut b = [0; 4];
                self.insert(c.encode_utf8(&mut b));
            }
            KeyCode::Backspace => {
                let p = self.prev();
                self.text.replace_range(p..self.cursor, "");
                self.cursor = p;
            }
            KeyCode::Delete => {
                let n = self.next();
                self.text.replace_range(self.cursor..n, "");
            }
            KeyCode::Left => self.cursor = self.prev(),
            KeyCode::Right => self.cursor = self.next(),
            KeyCode::Home => self.cursor = self.line_start(),
            KeyCode::End => self.cursor = self.line_end(),
            _ => return false,
        }
        true
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |i| self.cursor + i)
    }

    fn delete_word(&mut self) {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end();
        // The space can take more than 1 byte, like U+00A0
        let start = trimmed.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Cursor as (row, display column)
    pub fn cursor_pos(&self) -> (u16, u16) {
        let before = &self.text[..self.cursor];
        let row = before.matches('\n').count() as u16;
        let col = before.rsplit('\n').next().unwrap_or("").width() as u16;
        (row, col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn edit() {
        let mut t = TextBuf::new("", true);
        for c in "héllo world".chars() {
            t.key(&k(KeyCode::Char(c)));
        }
        t.key(&KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(t.text, "héllo ");
        t.key(&k(KeyCode::Left));
        t.key(&k(KeyCode::Left));
        t.key(&k(KeyCode::Backspace));
        assert_eq!(t.text, "hélo ");
        t.insert("\nx");
        assert_eq!(t.cursor_pos(), (1, 1));
        let mut single = TextBuf::new("", false);
        single.insert("a\nb");
        assert_eq!(single.text, "a b");
    }

    #[test]
    fn delete_word_after_a_wide_space() {
        let mut b = TextBuf::new("a\u{a0}bc", false);
        b.delete_word();
        assert_eq!(b.text, "a\u{a0}");
    }
}
