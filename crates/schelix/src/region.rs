//! Finding the code to evaluate: the current line, a range of lines, or the
//! SCIDE-style "region" (block) around the cursor.
//!
//! A region is a pair of matching parentheses where both the `(` and the `)`
//! are the first non-blank character on their lines:
//!
//! ```supercollider
//! (
//! var freq = 440;
//! { SinOsc.ar(freq) * 0.1 }.play;
//! )
//! ```
//!
//! If the cursor is inside several nested regions the outermost one wins. If it
//! is in none, the current line is used (like Ctrl+Enter in SCIDE).
//!
//! Brackets inside comments (`//`, nested `/* */`), strings, symbols (`'..'`)
//! and character literals (`$(`) are ignored.

/// A piece of the document. Byte offsets (`end` exclusive) and 0-based lines
/// (`end_line` inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub start_line: usize,
    pub end_line: usize,
}

impl Region {
    pub fn text<'a>(&self, doc: &'a str) -> &'a str {
        &doc[self.start..self.end]
    }
}

/// Byte offset at which each line starts.
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

/// Byte range of `line`'s content, without the line ending.
fn line_bounds(text: &str, starts: &[usize], line: usize) -> Option<(usize, usize)> {
    let start = *starts.get(line)?;
    let mut end = starts.get(line + 1).map_or(text.len(), |next| next - 1);
    if end < start {
        // a trailing "\n" at EOF yields an empty last line
        end = start;
    }
    if text[start..end].ends_with('\r') {
        end -= 1;
    }
    Some((start, end))
}

/// The given line, or `None` if it is blank or out of range.
pub fn line_region(text: &str, line: usize) -> Option<Region> {
    lines_region(text, line, line)
}

/// Lines `first..=last`, or `None` if they are all blank.
pub fn lines_region(text: &str, first: usize, last: usize) -> Option<Region> {
    let starts = line_starts(text);
    let (first, last) = if first <= last {
        (first, last)
    } else {
        (last, first)
    };
    let last = last.min(starts.len().saturating_sub(1));
    let (start, _) = line_bounds(text, &starts, first)?;
    let (_, end) = line_bounds(text, &starts, last)?;
    if text[start..end].trim().is_empty() {
        return None;
    }
    Some(Region {
        start,
        end,
        start_line: first,
        end_line: last,
    })
}

/// The outermost region whose lines include `line` (0-based), falling back to
/// that line. Only the line matters: anywhere on a delimiter line, e.g. on the
/// `;` after `)`, counts as inside.
pub fn block_region(text: &str, line: usize) -> Option<Region> {
    let starts = line_starts(text);
    let at_line_start = |pos: usize| {
        let start = starts[line_of(&starts, pos)];
        text[start..pos].bytes().all(|b| b == b' ' || b == b'\t')
    };
    let outermost = paren_pairs(text)
        .into_iter()
        .filter(|&(open, close)| (line_of(&starts, open)..=line_of(&starts, close)).contains(&line))
        .filter(|&(open, close)| at_line_start(open) && at_line_start(close))
        .min_by_key(|&(open, _)| open);

    match outermost {
        Some((open, close)) => Some(Region {
            start: open,
            end: close + 1,
            start_line: line_of(&starts, open),
            end_line: line_of(&starts, close),
        }),
        None => line_region(text, line),
    }
}

fn line_of(starts: &[usize], pos: usize) -> usize {
    starts.partition_point(|&s| s <= pos) - 1
}

/// Matching `(`/`)` byte offsets that are real code, not inside comments,
/// strings, symbols or char literals. Unmatched brackets are dropped.
pub fn paren_pairs(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut pairs = Vec::new();
    let mut stack = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                // SC block comments nest
                let mut depth = 1;
                i += 2;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                continue;
            }
            b'$' => {
                // char literal: $c or $\c
                i += if bytes.get(i + 1) == Some(&b'\\') {
                    3
                } else {
                    2
                };
                continue;
            }
            b'(' => stack.push(i),
            b')' => {
                if let Some(open) = stack.pop() {
                    pairs.push((open, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    pairs.sort_unstable();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evaluates `block_region` with the cursor at the `|` marker (removed).
    fn block_at(src: &str) -> Option<String> {
        let offset = src.find('|').expect("cursor marker");
        let text = src.replacen('|', "", 1);
        let line = line_of(&line_starts(&text), offset);
        block_region(&text, line).map(|r| r.text(&text).to_owned())
    }

    #[test]
    fn simple_block() {
        let src = "(\nvar x = 1;\nx.po|stln;\n)\n";
        assert_eq!(block_at(src).unwrap(), "(\nvar x = 1;\nx.postln;\n)");
    }

    #[test]
    fn cursor_on_delimiters() {
        assert_eq!(block_at("|(\n1\n)").unwrap(), "(\n1\n)");
        assert_eq!(block_at("(\n1\n|)").unwrap(), "(\n1\n)");
        assert_eq!(block_at("(\n1\n)|;").unwrap(), "(\n1\n)");
        assert_eq!(
            block_at("(  // comm|ent\n1\n)").unwrap(),
            "(  // comment\n1\n)"
        );
    }

    #[test]
    fn neighbouring_blocks() {
        // delimiter lines belong to their own block only
        let src = "(\n1\n|)\n(\n2\n)";
        assert_eq!(block_at(src).unwrap(), "(\n1\n)");
        let src = "(\n1\n)\n|(\n2\n)";
        assert_eq!(block_at(src).unwrap(), "(\n2\n)");
    }

    #[test]
    fn outside_block_falls_back_to_line() {
        let src = "(\n1\n)\n2.po|stln;\n";
        assert_eq!(block_at(src).unwrap(), "2.postln;");
    }

    #[test]
    fn inline_parens_are_not_regions() {
        let src = "x = (1 + |2) * 3;\n";
        assert_eq!(block_at(src).unwrap(), "x = (1 + 2) * 3;");
        let src = "(\nPbind(\n  \\a, |1\n).play;\n)";
        assert_eq!(block_at(src).unwrap(), "(\nPbind(\n  \\a, 1\n).play;\n)");
    }

    #[test]
    fn nested_regions_pick_outermost() {
        let src = "(\n  (\n  |1\n  )\n)\n";
        assert_eq!(block_at(src).unwrap(), "(\n  (\n  1\n  )\n)");
    }

    #[test]
    fn indented_region() {
        let src = "\t(\n\t|1\n\t)\n";
        assert_eq!(block_at(src).unwrap(), "(\n\t1\n\t)");
    }

    #[test]
    fn brackets_in_strings_comments_symbols_chars() {
        let src = "(\n\"(\";\n'(';\n$(;\n$\\);\n// )\n/* ) /* ) */ ) */\n|1\n)";
        let block = block_at(src).unwrap();
        assert!(block.starts_with("(\n\"(\""), "{block}");
        assert!(block.ends_with("1\n)"), "{block}");
    }

    #[test]
    fn escaped_quotes_in_strings() {
        let src = "(\n\"a\\\")\";\n|1\n)";
        assert_eq!(block_at(src).unwrap(), "(\n\"a\\\")\";\n1\n)");
    }

    #[test]
    fn unterminated_region_falls_back_to_line() {
        let src = "(\nfoo.ba|r;\n";
        assert_eq!(block_at(src).unwrap(), "foo.bar;");
    }

    #[test]
    fn crlf() {
        let src = "(\r\n|1\r\n)\r\n";
        assert_eq!(block_at(src).unwrap(), "(\r\n1\r\n)");
        assert_eq!(
            line_region("a\r\nb\r\n", 0).unwrap().text("a\r\nb\r\n"),
            "a"
        );
    }

    #[test]
    fn blank_line_is_nothing() {
        assert_eq!(block_at("1;\n  |  \n2;"), None);
        assert_eq!(line_region("a\n", 5), None);
    }

    #[test]
    fn lines() {
        let text = "a\nb\nc\n";
        let r = lines_region(text, 0, 1).unwrap();
        assert_eq!(r.text(text), "a\nb");
        assert_eq!((r.start_line, r.end_line), (0, 1));
        assert_eq!(lines_region(text, 2, 1).unwrap().text(text), "b\nc");
        // a trailing newline yields an empty last line; clamp to it
        assert_eq!(lines_region(text, 1, 99).unwrap().text(text), "b\nc\n");
    }

    #[test]
    fn regions_report_lines() {
        let text = "1;\n(\n2\n)\n";
        let r = block_region(text, 2).unwrap();
        assert_eq!((r.start_line, r.end_line), (1, 3));
    }

    #[test]
    fn unicode() {
        let src = "(\n\"ünï\"; $ü; |1\n)";
        assert_eq!(block_at(src).unwrap(), "(\n\"ünï\"; $ü; 1\n)");
    }

    #[test]
    fn out_of_range_line_is_nothing() {
        assert_eq!(block_region("(\n1\n)", 7), None);
    }
}
