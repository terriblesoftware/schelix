//! Open documents (kept in sync with the editor) and the evaluation errors
//! attached to them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lsp_types::{
    Diagnostic, DiagnosticSeverity, Position, Range, TextDocumentContentChangeEvent, Url,
};

/// How LSP `Position::character` counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
}

/// An error from evaluating `start_line..=end_line` (0-based).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalError {
    pub start_line: usize,
    pub end_line: usize,
    pub message: String,
}

#[derive(Debug)]
pub struct Doc {
    pub text: String,
    pub path: Option<PathBuf>,
    pub errors: Vec<EvalError>,
    /// Bumped on every edit (and from a shared clock across documents, so the
    /// most recently used match of an ambiguous path wins).
    pub version: u64,
}

#[derive(Debug)]
pub struct Docs {
    pub encoding: Encoding,
    docs: HashMap<Url, Doc>,
    clock: u64,
}

impl Docs {
    pub fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            docs: HashMap::new(),
            clock: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    pub fn open(&mut self, uri: Url, text: String) {
        let version = self.tick();
        let path = uri.to_file_path().ok();
        self.docs.insert(
            uri,
            Doc {
                text,
                path,
                errors: Vec::new(),
                version,
            },
        );
    }

    pub fn close(&mut self, uri: &Url) {
        self.docs.remove(uri);
    }

    pub fn get(&self, uri: &Url) -> Option<&Doc> {
        self.docs.get(uri)
    }

    pub fn get_mut(&mut self, uri: &Url) -> Option<&mut Doc> {
        self.docs.get_mut(uri)
    }

    /// Applies edits. Returns true if evaluation errors were dropped or moved,
    /// i.e. diagnostics need republishing.
    pub fn change(&mut self, uri: &Url, changes: Vec<TextDocumentContentChangeEvent>) -> bool {
        let version = self.tick();
        let encoding = self.encoding;
        let Some(doc) = self.docs.get_mut(uri) else {
            return false;
        };
        doc.version = version;
        let mut dirty = false;
        for change in changes {
            match change.range {
                None => {
                    doc.text = change.text;
                    dirty |= !doc.errors.is_empty();
                    doc.errors.clear();
                }
                Some(range) => {
                    let start = offset_at(&doc.text, range.start, encoding);
                    let end = offset_at(&doc.text, range.end, encoding).max(start);
                    // whether the edit starts at the beginning of a line (checked before it)
                    let starts_line = start == 0 || doc.text.as_bytes()[start - 1] == b'\n';
                    doc.text.replace_range(start..end, &change.text);
                    dirty |= shift_errors(&mut doc.errors, range, &change.text, starts_line);
                }
            }
        }
        dirty
    }

    /// Finds the open document for a path as Helix's `%{buffer_name}` gives it:
    /// relative to Helix's working directory, `~/`-relative when outside it, or
    /// absolute. We know neither directory for sure, so relative paths match by
    /// trailing components, and the most recently used match wins.
    pub fn find_by_path(&self, path: &str) -> Option<&Url> {
        let wanted = Path::new(path);
        let wanted = wanted.strip_prefix("~").unwrap_or(wanted);
        self.docs
            .iter()
            .filter(|(_, doc)| {
                doc.path.as_deref().is_some_and(|p| {
                    if wanted.is_absolute() {
                        p == wanted
                    } else {
                        !wanted.as_os_str().is_empty() && p.ends_with(wanted)
                    }
                })
            })
            .max_by_key(|(_, doc)| doc.version)
            .map(|(uri, _)| uri)
    }

    pub fn uris_with_errors(&self) -> Vec<Url> {
        self.docs
            .iter()
            .filter(|(_, d)| !d.errors.is_empty())
            .map(|(u, _)| u.clone())
            .collect()
    }

    pub fn diagnostics(&self, uri: &Url) -> Vec<Diagnostic> {
        let Some(doc) = self.docs.get(uri) else {
            return Vec::new();
        };
        doc.errors
            .iter()
            .map(|err| Diagnostic {
                range: line_span(&doc.text, err.start_line, err.end_line, self.encoding),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("schelix".into()),
                message: err.message.clone(),
                ..Default::default()
            })
            .collect()
    }
}

impl Doc {
    /// Records an evaluation error, replacing older ones on overlapping lines.
    pub fn add_error(&mut self, err: EvalError) {
        self.clear_errors(err.start_line, err.end_line);
        self.errors.push(err);
    }

    /// Drops errors overlapping `start..=end`. Returns true if any were dropped.
    pub fn clear_errors(&mut self, start: usize, end: usize) -> bool {
        let before = self.errors.len();
        self.errors
            .retain(|e| e.end_line < start || e.start_line > end);
        before != self.errors.len()
    }
}

/// Moves error line spans for an edit replacing `range` with `text`, and drops
/// errors whose lines the edit changes. `starts_line` tells whether
/// `range.start` is at the beginning of a line. Returns true if anything moved
/// or was dropped.
fn shift_errors(errors: &mut Vec<EvalError>, range: Range, text: &str, starts_line: bool) -> bool {
    let (start, end) = (range.start.line as usize, range.end.line as usize);
    let added = text.matches('\n').count() as isize;
    let delta = added - end.saturating_sub(start) as isize;
    // If the edit ends at the start of line `end` and what it leaves before
    // that point ends a line, the old line `end` keeps its content and only
    // moves. This is how whole lines are inserted ("x\n" at col 0) or deleted.
    let end_kept =
        range.end.character == 0 && (text.ends_with('\n') || (text.is_empty() && starts_line));
    // first old line that survives unchanged below the edit
    let below = if end_kept { end } else { end + 1 };

    let mut dirty = false;
    errors.retain_mut(|err| {
        if err.end_line < start {
            true
        } else if err.start_line >= below {
            if delta != 0 {
                err.start_line = err.start_line.saturating_add_signed(delta);
                err.end_line = err.end_line.saturating_add_signed(delta);
                dirty = true;
            }
            true
        } else {
            dirty = true;
            false
        }
    });
    dirty
}

/// Byte offset of an LSP position (clamped to the document).
pub fn offset_at(text: &str, pos: Position, encoding: Encoding) -> usize {
    let mut line_start = 0;
    for _ in 0..pos.line {
        match text[line_start..].find('\n') {
            Some(i) => line_start += i + 1,
            None => return text.len(),
        }
    }
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |i| line_start + i);
    let line = &text[line_start..line_end];
    let mut units = 0usize;
    for (i, ch) in line.char_indices() {
        if units >= pos.character as usize {
            return line_start + i;
        }
        units += match encoding {
            Encoding::Utf8 => ch.len_utf8(),
            Encoding::Utf16 => ch.len_utf16(),
        };
    }
    line_end
}

/// LSP position of a byte offset.
pub fn position_of(text: &str, offset: usize, encoding: Encoding) -> Position {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let segment = &text[line_start..offset];
    let character = match encoding {
        Encoding::Utf8 => segment.len(),
        Encoding::Utf16 => segment.encode_utf16().count(),
    };
    Position::new(line as u32, character as u32)
}

/// From the first non-blank char of `start_line` to the end of `end_line`.
fn line_span(text: &str, start_line: usize, end_line: usize, encoding: Encoding) -> Range {
    let starts = crate::region::line_starts(text);
    let last = starts.len() - 1;
    let start_line = start_line.min(last);
    let end_line = end_line.min(last).max(start_line);
    let line_text = |l: usize| {
        let s = starts[l];
        let e = starts.get(l + 1).map_or(text.len(), |n| n - 1);
        (s, text[s..e.max(s)].trim_end_matches('\r'))
    };
    let (s, first) = line_text(start_line);
    let indent = first.len() - first.trim_start().len();
    let (e, last_text) = line_text(end_line);
    Range::new(
        position_of(text, s + indent, encoding),
        position_of(text, e + last_text.len(), encoding),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri() -> Url {
        Url::parse("file:///tmp/a.scd").unwrap()
    }

    fn edit(sl: u32, sc: u32, el: u32, ec: u32, text: &str) -> TextDocumentContentChangeEvent {
        TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(sl, sc), Position::new(el, ec))),
            range_length: None,
            text: text.into(),
        }
    }

    #[test]
    fn positions_round_trip() {
        let text = "aü😀b\nxyz";
        for enc in [Encoding::Utf8, Encoding::Utf16] {
            for (off, _) in text.char_indices() {
                assert_eq!(offset_at(text, position_of(text, off, enc), enc), off);
            }
        }
        // past end of line clamps to the line end
        assert_eq!(offset_at(text, Position::new(0, 99), Encoding::Utf16), 8);
        assert_eq!(
            offset_at(text, Position::new(9, 0), Encoding::Utf16),
            text.len()
        );
    }

    #[test]
    fn incremental_edits_apply() {
        let mut docs = Docs::new(Encoding::Utf16);
        docs.open(uri(), "hello\nworld\n".into());
        docs.change(&uri(), vec![edit(1, 0, 1, 5, "there")]);
        docs.change(&uri(), vec![edit(0, 5, 0, 5, ",")]);
        assert_eq!(docs.get(&uri()).unwrap().text, "hello,\nthere\n");
    }

    fn err(s: usize, e: usize) -> EvalError {
        EvalError {
            start_line: s,
            end_line: e,
            message: "x".into(),
        }
    }

    /// Opens "a\nb\nc\nd\ne\n" with an error on lines 2..=3, applies `edit`
    /// and returns the remaining errors' spans.
    fn errors_after(edit: TextDocumentContentChangeEvent) -> Vec<(usize, usize)> {
        let mut docs = Docs::new(Encoding::Utf8);
        docs.open(uri(), "a\nb\nc\nd\ne\n".into());
        docs.get_mut(&uri()).unwrap().add_error(err(2, 3));
        docs.change(&uri(), vec![edit]);
        let doc = docs.get(&uri()).unwrap();
        doc.errors
            .iter()
            .map(|e| (e.start_line, e.end_line))
            .collect()
    }

    #[test]
    fn errors_follow_and_vanish_with_edits() {
        // newline at the end of a line above: moves down
        assert_eq!(errors_after(edit(0, 1, 0, 1, "\n")), [(3, 4)]);
        // whole line inserted right above (`O`-style, at column 0): moves down
        assert_eq!(errors_after(edit(2, 0, 2, 0, "new\n")), [(3, 4)]);
        // line above deleted: moves up
        assert_eq!(errors_after(edit(1, 0, 2, 0, "")), [(1, 2)]);
        // edit on a line above or below without newlines: unaffected
        assert_eq!(errors_after(edit(0, 0, 0, 1, "z")), [(2, 3)]);
        assert_eq!(errors_after(edit(4, 0, 4, 1, "z")), [(2, 3)]);
        // typing inside, inserting a line inside, joining into it: dropped
        assert_eq!(errors_after(edit(3, 0, 3, 0, "q")), []);
        assert_eq!(errors_after(edit(3, 0, 3, 0, "q\n")), []);
        assert_eq!(errors_after(edit(1, 1, 2, 0, "")), []);
        // deleting the error's lines: dropped
        assert_eq!(errors_after(edit(2, 0, 4, 0, "")), []);
    }

    #[test]
    fn change_reports_dirty_only_when_errors_change() {
        let mut docs = Docs::new(Encoding::Utf8);
        docs.open(uri(), "a\nb\nc\n".into());
        docs.get_mut(&uri()).unwrap().add_error(err(1, 1));
        assert!(!docs.change(&uri(), vec![edit(2, 0, 2, 0, "z")]));
        assert!(docs.change(&uri(), vec![edit(0, 0, 0, 0, "\n")]));
        assert!(docs.change(&uri(), vec![edit(2, 0, 2, 0, "q")]));
        assert!(!docs.change(&uri(), vec![edit(0, 0, 0, 0, "\n")]));
    }

    #[test]
    fn finds_docs_by_relative_path() {
        let mut docs = Docs::new(Encoding::Utf8);
        docs.open(
            Url::parse("file:///home/u/proj/a.scd").unwrap(),
            String::new(),
        );
        docs.open(
            Url::parse("file:///home/u/other/a.scd").unwrap(),
            String::new(),
        );
        docs.open(
            Url::parse("file:///home/u/proj/sub/b.scd").unwrap(),
            String::new(),
        );
        assert_eq!(
            docs.find_by_path("sub/b.scd").unwrap().path(),
            "/home/u/proj/sub/b.scd"
        );
        assert_eq!(
            docs.find_by_path("proj/a.scd").unwrap().path(),
            "/home/u/proj/a.scd"
        );
        // ambiguous: the latest opened/edited wins
        assert_eq!(
            docs.find_by_path("a.scd").unwrap().path(),
            "/home/u/other/a.scd"
        );
        assert_eq!(
            docs.find_by_path("/home/u/proj/a.scd").unwrap().path(),
            "/home/u/proj/a.scd"
        );
        // outside Helix's cwd but in $HOME, Helix shows "~/..."
        assert_eq!(
            docs.find_by_path("~/proj/sub/b.scd").unwrap().path(),
            "/home/u/proj/sub/b.scd"
        );
        assert!(docs.find_by_path("~").is_none());
        assert!(docs.find_by_path("").is_none());
        assert!(docs.find_by_path("b.scd/x").is_none());
        // "b.scd" must match whole components, not a suffix of "sub/xb.scd"
        assert!(docs.find_by_path("ub/b.scd").is_none());
    }

    #[test]
    fn diagnostic_span_skips_indent() {
        let mut docs = Docs::new(Encoding::Utf8);
        docs.open(uri(), "x\n  foo.bar;\r\ny\n".into());
        docs.get_mut(&uri()).unwrap().add_error(EvalError {
            start_line: 1,
            end_line: 1,
            message: "m".into(),
        });
        let diags = docs.diagnostics(&uri());
        assert_eq!(
            diags[0].range,
            Range::new(Position::new(1, 2), Position::new(1, 10))
        );
    }
}
