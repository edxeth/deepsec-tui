//! A one-line text input for type mode (form fields, filters, dialog
//! inputs). Shows the end of a long text so the cursor stays visible.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::ui::clean::clean_line;
use crate::ui::text::width;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineInput {
    text: String,
    /// Cursor as a byte index on a char boundary.
    cursor: usize,
    /// Keep a typed or pasted control character (tab, ctrl+letter) in the
    /// text instead of ignoring the key, so validation can refuse it with a
    /// message (validation 2 defect 5). Form fields only.
    controls: bool,
}

/// The C0 control character a key stands for when a terminal reports it:
/// tab, or ctrl+letter (U+0001..U+001A), ctrl+4..7 (U+001C..U+001F).
fn control_of(ev: &KeyEvent) -> Option<char> {
    match ev.code {
        KeyCode::Tab => Some('\t'),
        KeyCode::Char(c) if ev.modifiers.contains(KeyModifiers::CONTROL) => match c {
            'a'..='z' => Some(char::from(c as u8 - b'a' + 1)),
            '4'..='7' => Some(char::from(c as u8 - b'4' + 0x1c)),
            _ => None,
        },
        _ => None,
    }
}

/// What a key did to the input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    /// The text or the cursor changed.
    Edited,
    /// enter
    Submit,
    /// esc
    Cancel,
    /// A key the input does not use (tab, up, down, ...).
    Ignored,
}

impl LineInput {
    pub fn new(text: &str) -> Self {
        LineInput {
            text: text.to_string(),
            cursor: text.len(),
            controls: false,
        }
    }

    /// The same input, keeping control characters (see `controls`).
    pub fn with_controls(mut self) -> Self {
        self.controls = true;
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
    }

    pub fn handle(&mut self, ev: &KeyEvent) -> InputEvent {
        let ctrl = ev.modifiers.contains(KeyModifiers::CONTROL);
        match ev.code {
            KeyCode::Enter => InputEvent::Submit,
            KeyCode::Esc => InputEvent::Cancel,
            KeyCode::Char('u') if ctrl => {
                self.text.drain(..self.cursor);
                self.cursor = 0;
                InputEvent::Edited
            }
            _ if self.controls && control_of(ev).is_some() => {
                let c = control_of(ev).expect("checked");
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                InputEvent::Edited
            }
            KeyCode::Char(_) if ctrl => InputEvent::Ignored,
            KeyCode::Char(c) => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
                InputEvent::Edited
            }
            KeyCode::Backspace => {
                if let Some(c) = self.text[..self.cursor].chars().next_back() {
                    self.cursor -= c.len_utf8();
                    self.text.remove(self.cursor);
                }
                InputEvent::Edited
            }
            KeyCode::Delete => {
                if self.cursor < self.text.len() {
                    self.text.remove(self.cursor);
                }
                InputEvent::Edited
            }
            KeyCode::Left => {
                if let Some(c) = self.text[..self.cursor].chars().next_back() {
                    self.cursor -= c.len_utf8();
                }
                InputEvent::Edited
            }
            KeyCode::Right => {
                if let Some(c) = self.text[self.cursor..].chars().next() {
                    self.cursor += c.len_utf8();
                }
                InputEvent::Edited
            }
            KeyCode::Home => {
                self.cursor = 0;
                InputEvent::Edited
            }
            KeyCode::End => {
                self.cursor = self.text.len();
                InputEvent::Edited
            }
            _ => InputEvent::Ignored,
        }
    }

    /// Like [Self::view], but of the cleaned text (DESIGN.md §6 Clean text;
    /// closure review F19): typed or pasted control characters, escape
    /// sequences and overlay marks are drawn as clean_line draws them, while
    /// the input keeps the typed bytes. The cursor column is counted in the
    /// cleaned text, so it sits after what was typed before it.
    pub fn view_clean(&self, cells: usize, ascii: bool) -> (String, usize) {
        let full = clean_line(&self.text, ascii).into_string();
        let before = clean_line(&self.text[..self.cursor], ascii).into_string();
        // Cleaning reads left to right, so the cleaned head is a prefix of
        // the cleaned whole; when a removed run at the cursor makes them
        // differ, the cursor goes after the common part.
        let cursor = if full.starts_with(&before) {
            before.len()
        } else {
            full.char_indices()
                .zip(before.chars())
                .find(|((_, a), b)| a != b)
                .map_or(full.len().min(before.len()), |((i, _), _)| i)
        };
        LineInput {
            text: full,
            cursor,
            controls: self.controls,
        }
        .view(cells)
    }

    /// The part of the text to show in cells columns and the cursor column
    /// inside it. Long text scrolls so the cursor is always visible
    /// (baseline D12).
    pub fn view(&self, cells: usize) -> (String, usize) {
        let cells = cells.max(1);
        let before = &self.text[..self.cursor];
        let cur_x = width(before);
        if width(&self.text) < cells {
            return (self.text.clone(), cur_x);
        }
        // Start so that the cursor sits within the last cell.
        let mut start = 0;
        let mut skipped = 0;
        for c in self.text.chars() {
            if cur_x - skipped < cells {
                break;
            }
            skipped += width(c.encode_utf8(&mut [0u8; 4]));
            start += c.len_utf8();
        }
        let mut out = String::new();
        let mut used = 0;
        for c in self.text[start..].chars() {
            let w = width(c.encode_utf8(&mut [0u8; 4]));
            if used + w > cells {
                break;
            }
            used += w;
            out.push(c);
        }
        (out, cur_x - skipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn edits_and_cursor() {
        let mut i = LineInput::new("ab");
        i.handle(&key(KeyCode::Left));
        i.handle(&key(KeyCode::Char('x')));
        assert_eq!(i.text(), "axb");
        i.handle(&key(KeyCode::Backspace));
        assert_eq!(i.text(), "ab");
        assert_eq!(i.handle(&key(KeyCode::Enter)), InputEvent::Submit);
    }

    // The shown slice is clean (no control character, escape text or overlay
    // mark), the typed bytes stay, and the cursor column counts the cleaned cells before it (closure review F19).
    #[test]
    fn clean_view_keeps_bytes_and_places_the_cursor() {
        let raw = "a\u{1b}[31mb\u{20DD}c\td";
        let mut i = LineInput::new(raw);
        for _ in 0..2 {
            i.handle(&key(KeyCode::Left));
        }
        assert_eq!(i.text(), raw);
        let (shown, x) = i.view_clean(40, false);
        assert!(!shown.chars().any(|c| c.is_control()), "{shown:?}");
        assert!(
            !shown.contains("[31m") && !shown.contains('\u{20DD}'),
            "{shown:?}"
        );
        // The cursor is before the tab: after 'a', the escape mark, 'b', the overlay mark, 'c'.
        let head = clean_line("a\u{1b}[31mb\u{20DD}c", false);
        assert_eq!(x, width(&head), "{shown:?}");
        assert!(shown.starts_with(head.as_str()), "{shown:?}");
        // A long cleaned text scrolls to keep the cursor visible, as view does.
        let long = LineInput::new(&"\u{1b}[2Jab".repeat(20));
        let (shown, x) = long.view_clean(10, true);
        assert!(
            shown.is_ascii() && width(&shown) <= 10 && x < 10,
            "{shown:?} {x}"
        );
    }

    // While typing a long value, the end of the text and the cursor stay visible (baseline D12).
    #[test]
    fn long_text_keeps_cursor_visible() {
        let i = LineInput::new("abcdefghijklmnopqrstuvwxyz");
        let (shown, x) = i.view(10);
        assert!(shown.ends_with('z'), "{shown}");
        assert!(x < 10);
        assert_eq!(width(&shown), x);
    }
}
