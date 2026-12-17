//! Clean text from untrusted programs (the diff of a DevVM branch)

/// Longest line in clean text, in characters
pub const MAX_LINE: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Clean {
    pub text: String,
    /// Characters that were removed or changed, not counting `\r` of a `\r\n`
    pub removed: u32,
}

/// Characters that hide text or change its order, like U+202E
pub fn is_hidden_format(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{FEFF}'
    )
}

/// A character that must not reach a screen from an untrusted line of text
pub fn is_unsafe_inline(c: char) -> bool {
    c.is_control() || is_hidden_format(c)
}

/// One line of untrusted text with no control, hiding or reordering characters
pub fn clean_inline(text: &str) -> String {
    text.chars().filter(|c| !is_unsafe_inline(*c)).collect()
}

/// Keeps text, tab and newline. Removes escape sequences with their payload, other control
/// characters, C1 controls, and characters that hide or reorder text.
/// A line is cut at `MAX_LINE` characters and ends with `...`
pub fn clean_text(bytes: &[u8]) -> Clean {
    let input = String::from_utf8_lossy(bytes);
    let mut out = String::with_capacity(input.len());
    let mut removed = 0u32;
    let mut line_len = 0usize;
    let mut skipping_line = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                out.push('\n');
                line_len = 0;
                skipping_line = false;
            }
            '\r' => {
                // `\r\n` is a normal line end; a lone `\r` can overwrite text
                if chars.peek() != Some(&'\n') {
                    removed += 1;
                }
            }
            '\x1b' => {
                removed += 1;
                skip_escape(&mut chars, &mut removed);
            }
            '\u{9b}' => {
                removed += 1;
                skip_csi(&mut chars, &mut removed);
            }
            '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => {
                removed += 1;
                skip_string(&mut chars, &mut removed);
            }
            c if c != '\t' && (c.is_control() || is_hidden_format(c)) => removed += 1,
            c => {
                if skipping_line {
                    continue;
                }
                if line_len >= MAX_LINE {
                    out.push_str("...");
                    skipping_line = true;
                    continue;
                }
                out.push(c);
                line_len += 1;
            }
        }
    }
    Clean { text: out, removed }
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// After ESC
fn skip_escape(chars: &mut Chars, removed: &mut u32) {
    match chars.peek().copied() {
        Some('[') => {
            chars.next();
            *removed += 1;
            skip_csi(chars, removed);
        }
        Some(']' | 'P' | '_' | '^' | 'X') => {
            chars.next();
            *removed += 1;
            skip_string(chars, removed);
        }
        // Two byte forms and forms with intermediate bytes: ESC, 0x20-0x2F ..., final 0x30-0x7E
        Some(c) if ('\u{20}'..='\u{2f}').contains(&c) => {
            while let Some(&c) = chars.peek() {
                if ('\u{20}'..='\u{2f}').contains(&c) {
                    chars.next();
                    *removed += 1;
                } else {
                    break;
                }
            }
            if matches!(chars.peek(), Some(c) if ('\u{30}'..='\u{7e}').contains(c)) {
                chars.next();
                *removed += 1;
            }
        }
        Some(c) if ('\u{30}'..='\u{7e}').contains(&c) => {
            chars.next();
            *removed += 1;
        }
        _ => {}
    }
}

/// After `ESC [`: parameter bytes, intermediate bytes, one final byte
fn skip_csi(chars: &mut Chars, removed: &mut u32) {
    while let Some(&c) = chars.peek() {
        if ('\u{20}'..='\u{3f}').contains(&c) {
            chars.next();
            *removed += 1;
        } else {
            break;
        }
    }
    if matches!(chars.peek(), Some(c) if ('\u{40}'..='\u{7e}').contains(c)) {
        chars.next();
        *removed += 1;
    }
}

/// OSC, DCS, APC, PM and SOS: until BEL or ST (`ESC \` or U+009C). A newline ends it too, so a
/// missing terminator cannot hide the rest of the text
fn skip_string(chars: &mut Chars, removed: &mut u32) {
    while let Some(&c) = chars.peek() {
        match c {
            '\n' => return,
            '\x07' | '\u{9c}' => {
                chars.next();
                *removed += 1;
                return;
            }
            '\x1b' => {
                chars.next();
                *removed += 1;
                if chars.peek() == Some(&'\\') {
                    chars.next();
                    *removed += 1;
                }
                return;
            }
            _ => {
                chars.next();
                *removed += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(s: &[u8]) -> String {
        clean_text(s).text
    }

    #[test]
    fn plain_text_is_kept() {
        assert_eq!(clean(b"a\tb\nc\n"), "a\tb\nc\n");
        assert_eq!(clean("+caf\u{e9} \u{1f600}\n".as_bytes()), "+caf\u{e9} \u{1f600}\n");
        assert_eq!(clean_text(b"a\r\nb").removed, 0);
        assert_eq!(clean(b"a\r\nb\r\n"), "a\nb\n");
    }

    #[test]
    fn escape_sequences_leave_no_payload() {
        let cases: &[&[u8]] = &[
            b"x\x1b]0;pwned title\x07y",
            b"x\x1b]52;c;AAAA\x1b\\y",
            b"x\x1b[31my",
            b"x\x1b[2Jy",
            b"x\x1b[?1049hy",
            b"x\x1bP1$rpayload\x1b\\y",
            b"x\x1b_Gpayload\x1b\\y",
            b"x\x1b^pm\x07y",
            b"x\x1bXsos\x07y",
            b"x\x1b(By",
            b"x\x1bcy",
            "x\u{9b}31my".as_bytes(),
            "x\u{9d}0;title\u{9c}y".as_bytes(),
        ];
        for c in cases {
            assert_eq!(clean(c), "xy", "{:?}", String::from_utf8_lossy(c));
        }
    }

    #[test]
    fn unfinished_sequences_do_not_panic() {
        assert_eq!(clean(b"a\x1b"), "a");
        assert_eq!(clean(b"a\x1b["), "a");
        assert_eq!(clean(b"a\x1b]0;never ends"), "a");
        // A string without end stops at the newline
        assert_eq!(clean(b"a\x1b]0;title\nb"), "a\nb");
    }

    #[test]
    fn controls_and_lone_cr() {
        assert_eq!(clean(b"a\x00b\x07c\x08d\x7fe"), "abcde");
        assert_eq!(clean(b"abc\rXY"), "abcXY");
        assert_eq!(clean_text(b"abc\rXY").removed, 1);
    }

    #[test]
    fn hidden_and_bidi_characters() {
        let c = clean_text("a\u{202e}b\u{200b}c\u{2066}d\u{feff}e\u{2028}".as_bytes());
        assert_eq!(c.text, "abcde");
        assert_eq!(c.removed, 5);
    }

    #[test]
    fn bad_utf8() {
        assert_eq!(clean(b"a\xffb"), "a\u{fffd}b");
    }

    #[test]
    fn long_lines_are_cut() {
        let long = "x".repeat(MAX_LINE + 50);
        let out = clean(format!("{long}\nshort\n").as_bytes());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0].chars().count(), MAX_LINE + 3);
        assert!(lines[0].ends_with("..."));
        assert_eq!(lines[1], "short");
    }

    /// Whatever the bytes are, no control character other than tab and newline is left
    #[test]
    fn no_control_character_survives() {
        let prefixes: [&[u8]; 6] = [b"", b"\x1b", b"\x1b[", b"\x1b]", b"\x1bP", b"\xc2"];
        for prefix in prefixes {
            for b in 0..=255u8 {
                for tail in [&b""[..], b"zz", b"\x07", b"\x1b\\"] {
                    let mut input = b"+ok ".to_vec();
                    input.extend_from_slice(prefix);
                    input.push(b);
                    input.extend_from_slice(tail);
                    let out = clean(&input);
                    assert!(out.chars().all(|c| c == '\n' || c == '\t' || !c.is_control()), "{input:?} gave {out:?}");
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLine {
    /// `diff --git`, `index`, `---`, `+++` and other header lines
    Header,
    Hunk,
    Add,
    Del,
    Context,
}

/// What a line of a unified diff is, from its first characters
pub fn diff_line_kind(line: &str) -> DiffLine {
    if line.starts_with("diff --git")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
        || line.starts_with("new file mode")
        || line.starts_with("deleted file mode")
        || line.starts_with("similarity index")
        || line.starts_with("rename ")
        || line.starts_with("Binary files")
    {
        DiffLine::Header
    } else if line.starts_with("@@") {
        DiffLine::Hunk
    } else if line.starts_with('+') {
        DiffLine::Add
    } else if line.starts_with('-') {
        DiffLine::Del
    } else {
        DiffLine::Context
    }
}

#[cfg(test)]
mod kind_tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(diff_line_kind("diff --git a/x b/x"), DiffLine::Header);
        assert_eq!(diff_line_kind("+++ b/x"), DiffLine::Header);
        assert_eq!(diff_line_kind("--- a/x"), DiffLine::Header);
        assert_eq!(diff_line_kind("@@ -1 +1 @@"), DiffLine::Hunk);
        assert_eq!(diff_line_kind("+a"), DiffLine::Add);
        assert_eq!(diff_line_kind("-a"), DiffLine::Del);
        assert_eq!(diff_line_kind(" a"), DiffLine::Context);
    }
}
