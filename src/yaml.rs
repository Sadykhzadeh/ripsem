use std::path::Path;

use crate::chunk::Chunk;

/// The most lines before a long entry that are cut together with its head.
const HEAD: usize = 10;

pub fn is_yaml(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        crate::lang::extensions("yaml")
            .iter()
            .any(|y| e.eq_ignore_ascii_case(y))
    })
}

/// Cuts a YAML file at its top-level keys and list items, so a chunk begins at
/// an entry and not in the middle of one. Entries are packed into chunks of up
/// to `max_lines` lines; an entry longer than that is cut again at its own next
/// level of indentation, and what has no level to cut at is cut in line windows.
/// None for a file with no lines.
pub fn chunk(text: &str, max_lines: usize, window: usize, overlap: usize) -> Option<Vec<Chunk>> {
    cut(text, max_lines, window, overlap, true, &yaml_shape)
}

pub fn is_toml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

/// Cuts a TOML file at its table headers, `[server]` and `[[bin]]`, the way a YAML file is cut at
/// its top-level keys: the keys of a table are one level below its header, so a table longer
/// than `max_lines` is cut between its keys.
pub fn chunk_toml(
    text: &str,
    max_lines: usize,
    window: usize,
    overlap: usize,
) -> Option<Vec<Chunk>> {
    cut(text, max_lines, window, overlap, false, &toml_shape)
}

/// What a cutter needs to know of each line of a file: its level, None for a line that
/// belongs to the entry below it, and whether it is a comment or marker that leads an entry.
struct Shape {
    ind: Vec<Option<usize>>,
    lead: Vec<bool>,
}

fn yaml_shape(lines: &[&str]) -> Shape {
    Shape {
        ind: lines.iter().map(|l| indent(l)).collect(),
        lead: lines.iter().map(|l| is_lead(l)).collect(),
    }
}

fn toml_shape(lines: &[&str]) -> Shape {
    // TOML has no document markers: a `---` is a line of a multi-line string.
    Shape {
        ind: lines.iter().map(|l| toml_indent(l)).collect(),
        lead: lines
            .iter()
            .map(|l| l.trim_start().starts_with('#'))
            .collect(),
    }
}

pub fn is_css(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["css", "scss", "less"]
            .iter()
            .any(|c| e.eq_ignore_ascii_case(c))
    })
}

/// SCSS and Less have `//` comments that run to the end of the line, which CSS has not.
fn has_line_comments(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("scss") || e.eq_ignore_ascii_case("less"))
}

/// Cuts a CSS file at its rules, and a rule or an `@media` block longer than `max_lines` at the
/// rules or declarations inside it, as a YAML file is cut at its entries, so a chunk begins at a
/// selector and not in the middle of a rule.
pub fn chunk_css(
    path: &Path,
    text: &str,
    max_lines: usize,
    window: usize,
    overlap: usize,
) -> Option<Vec<Chunk>> {
    let line_comments = has_line_comments(path);
    cut(text, max_lines, window, overlap, false, &|lines| {
        css_shape(lines, line_comments)
    })
}

/// A line is at the level of the braces open where it starts. A comment, and a line that goes on
/// a selector or a value, such as the second line of `a,\nb {`, are no start of an entry: a comment
/// leads the entry below it and the other belongs to the entry above.
fn css_shape(lines: &[&str], line_comments: bool) -> Shape {
    let mut ind = Vec::with_capacity(lines.len());
    let mut lead = Vec::with_capacity(lines.len());
    let (mut depth, mut in_comment, mut quote) = (0usize, false, None::<char>);
    // The last character of code before the line: a new entry follows `}`, `;` or `{`.
    let mut last: Option<char> = None;
    for line in lines {
        let starts_in_comment = in_comment;
        let (start_depth, start_last) = (depth, last);
        let mut code = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    in_comment = false;
                }
                continue;
            }
            if let Some(q) = quote {
                code = true;
                match c {
                    '\\' => {
                        chars.next();
                    }
                    c if c == q => quote = None,
                    _ => {}
                }
                continue;
            }
            match c {
                '/' if line_comments
                    && chars.peek() == Some(&'/')
                    && last.is_none_or(|l| matches!(l, '{' | '}' | ';')) =>
                {
                    // `url(http://x)` is no comment: one starts a line of its own or follows a
                    // declaration, and the rest of the line is gone.
                    break;
                }
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    in_comment = true;
                }
                '"' | '\'' => {
                    quote = Some(c);
                    code = true;
                    last = Some(c);
                }
                c if c.is_whitespace() => {}
                '{' => {
                    depth += 1;
                    code = true;
                    last = Some(c);
                }
                '}' => {
                    depth = depth.saturating_sub(1);
                    code = true;
                    last = Some(c);
                }
                _ => {
                    code = true;
                    last = Some(c);
                }
            }
        }
        // A string does not run past its line.
        quote = None;
        let comment_only = !code
            && (starts_in_comment
                || in_comment
                || line.contains("/*")
                || (line_comments && line.trim_start().starts_with("//")));
        let blank = !code && !comment_only;
        lead.push(comment_only);
        ind.push(match (blank || comment_only, start_last) {
            (true, _) => None,
            (false, None | Some('{' | '}' | ';')) => Some(start_depth * 2),
            // Goes on a selector or a value: never the start of an entry.
            (false, _) => Some(usize::MAX),
        });
    }
    Shape { ind, lead }
}

/// A table header is level 0 and what is under it level 1 or deeper.
fn toml_indent(line: &str) -> Option<usize> {
    let body = line.trim_start();
    if body.is_empty() || body.starts_with('#') {
        return None;
    }
    let depth = line.len() - body.len();
    Some(match depth == 0 && body.starts_with('[') {
        true => 0,
        false => depth + 1,
    })
}

fn cut(
    text: &str,
    max_lines: usize,
    window: usize,
    overlap: usize,
    documents: bool,
    shape: &dyn Fn(&[&str]) -> Shape,
) -> Option<Vec<Chunk>> {
    let lines: Vec<&str> = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .collect();
    if lines.is_empty() {
        return None;
    }
    let Shape { ind, lead } = shape(&lines);
    let mut cutter = Cutter {
        ind,
        closer: lines
            .iter()
            .map(|l| l.trim_start().starts_with(['}', ']', ')']))
            .collect(),
        lead,
        lines: &lines,
        max: max_lines.max(1),
        window,
        overlap,
        out: Vec::new(),
    };
    // Each document is cut on its own, and `packed` joins the small ones.
    let mut starts: Vec<usize> = (1..lines.len())
        .filter(|&i| documents && is_marker(lines[i]) && lines[i].starts_with("---"))
        .map(|mut i| {
            while i > 0 && cutter.lead[i - 1] && !is_marker(lines[i - 1]) {
                i -= 1;
            }
            i
        })
        .collect();
    starts.dedup();
    starts.insert(0, 0);
    starts.push(lines.len());
    for pair in starts.windows(2) {
        if pair[0] < pair[1] {
            cutter.pieces(pair[0], pair[0], pair[1]);
        }
    }
    Some(cutter.packed())
}

struct Cutter<'a> {
    /// What `indent`, a closing bracket and `is_lead` say of each line, read once.
    ind: Vec<Option<usize>>,
    closer: Vec<bool>,
    lead: Vec<bool>,
    lines: &'a [&'a str],
    max: usize,
    window: usize,
    overlap: usize,
    out: Vec<Chunk>,
}

/// The indentation of a line that holds content: None for a blank line, a
/// comment and a document marker, which belong to the entry below them.
fn indent(line: &str) -> Option<usize> {
    let body = line.trim_start();
    (!body.is_empty() && !body.starts_with('#') && !is_marker(line))
        .then(|| line.len() - body.len())
}

fn is_marker(line: &str) -> bool {
    ["---", "..."].iter().any(|m| {
        line.strip_prefix(m)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    })
}

fn is_lead(line: &str) -> bool {
    line.trim_start().starts_with('#') || is_marker(line)
}

impl Cutter<'_> {
    /// Chunks the lines `a..b`, whose first `from - a` lines are the head of an
    /// entry that this call cuts below.
    fn pieces(&mut self, a: usize, from: usize, b: usize) {
        let end = self.trimmed(a, b);
        if end - a <= self.max {
            self.push(a, end);
            return;
        }
        let Some(base) = (from..b).filter_map(|i| self.ind[i]).min() else {
            self.windows(a, end);
            return;
        };
        let starts: Vec<usize> = (from..b)
            .filter(|&i| self.ind[i] == Some(base) && !self.closer[i])
            .map(|mut i| {
                while i > from && self.lead[i - 1] {
                    i -= 1;
                }
                i
            })
            .collect();
        if starts.is_empty() {
            self.windows(a, end);
            return;
        }
        let mut bounds = starts.clone();
        bounds[0] = a;
        bounds.push(b);
        let mut current: Option<(usize, usize)> = None;
        for pair in bounds.windows(2) {
            let (s, e) = (pair[0], self.trimmed(pair[0], pair[1]));
            if e - s > self.max {
                // A few lines before a long entry, such as a name, go with its head.
                let mut head = s;
                if let Some((cs, ce)) = current.take() {
                    match ce - cs <= HEAD {
                        true => head = cs,
                        false => self.push(cs, ce),
                    }
                }
                let key = (s..e)
                    .find(|&i| self.ind[i] == Some(base))
                    .map_or(s, |i| i + 1);
                self.pieces(head, key.max(s + 1).max(from + 1), e);
                continue;
            }
            current = match current {
                Some((cs, ce)) if self.parts_documents(cs, ce, s) => {
                    self.push(cs, ce);
                    Some((s, e))
                }
                Some((cs, _)) if e - cs <= self.max => Some((cs, e)),
                Some((cs, ce)) => {
                    self.push(cs, ce);
                    Some((s, e))
                }
                None => Some((s, e)),
            };
        }
        if let Some((cs, ce)) = current {
            self.push(cs, ce);
        }
    }

    /// The chunks, with neighbours that follow each other joined while the two
    /// fit in one chunk, so the tails that cutting a long entry leaves are not
    /// chunks of a few lines each. Windows overlap and are left alone.
    fn packed(mut self) -> Vec<Chunk> {
        let mut out: Vec<Chunk> = Vec::new();
        let chunks = std::mem::take(&mut self.out);
        for chunk in chunks {
            let joins = out.last().is_some_and(|last| {
                !self.parts_documents(last.start_line - 1, last.end_line, chunk.start_line - 1)
                    && chunk.start_line > last.end_line
                    && chunk.end_line - last.start_line < self.max
                    && self.lines[last.end_line..chunk.start_line - 1]
                        .iter()
                        .all(|l| l.trim().is_empty())
            });
            match (joins, out.last_mut()) {
                (true, Some(last)) => {
                    last.text = self.lines[last.start_line - 1..chunk.end_line].join("\n");
                    last.end_line = chunk.end_line;
                }
                _ => out.push(chunk),
            }
        }
        out
    }

    /// Whether the entry at line `next` begins a new document and the lines `a..b` before it
    /// are more than a few: two documents are not joined in one chunk, as a short opening, such
    /// as a comment or a one-line document, goes with the document after it.
    fn parts_documents(&self, a: usize, b: usize, next: usize) -> bool {
        let mut at = next;
        while at < self.lines.len() && self.lead[at] {
            if is_marker(self.lines[at]) && self.lines[at].starts_with("---") {
                return b - a > HEAD;
            }
            at += 1;
        }
        false
    }

    /// `b` less the blank lines that end the range.
    fn trimmed(&self, a: usize, b: usize) -> usize {
        let mut end = b;
        while end > a && self.lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        end
    }

    fn push(&mut self, a: usize, b: usize) {
        let body = self.lines[a..b].join("\n");
        if crate::chunk::is_blank(&body) {
            return;
        }
        self.out.push(Chunk {
            start_line: a + 1,
            end_line: b,
            text: body,
            symbol: None,
            declarations: Vec::new(),
        });
    }

    fn windows(&mut self, a: usize, b: usize) {
        let body = self.lines[a..b].join("\n");
        for mut c in crate::chunk::chunk_file(&body, self.window, self.overlap) {
            c.start_line += a;
            c.end_line += a;
            self.out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(text: &str, max: usize) -> Vec<(usize, usize)> {
        chunk(text, max, 40, 8)
            .unwrap()
            .iter()
            .map(|c| (c.start_line, c.end_line))
            .collect()
    }

    fn entry(key: &str, lines: usize) -> String {
        let mut out = format!("{key}:\n");
        for i in 1..lines {
            out.push_str(&format!("  k{i}: v\n"));
        }
        out
    }

    fn toml_ranges(text: &str, max: usize) -> Vec<(usize, usize)> {
        chunk_toml(text, max, 40, 8)
            .unwrap()
            .iter()
            .map(|c| (c.start_line, c.end_line))
            .collect()
    }

    #[test]
    fn toml_chunks_are_cut_before_table_headers() {
        let mut text = String::from("title = \"x\"\n");
        for i in 0..8 {
            text.push_str(&format!("\n[[package]]\nname = \"p{i}\"\n"));
            for j in 0..9 {
                text.push_str(&format!("k{j} = {j}\n"));
            }
        }
        // a table is 12 lines with its blank line; five fit in 60 lines
        let found = toml_ranges(&text, 60);
        assert!(found.len() > 1, "{found:?}");
        for (start, _) in &found[1..] {
            let line = text.lines().nth(start - 1).unwrap();
            assert_eq!(line, "[[package]]", "{found:?}");
        }
    }

    #[test]
    fn a_toml_table_longer_than_the_window_is_cut_between_its_keys() {
        let mut text = String::from("[deps]\n");
        for i in 0..130 {
            text.push_str(&format!("d{i} = \"1\"\n"));
        }
        let found = toml_ranges(&text, 50);
        assert!(found.len() >= 3, "{found:?}");
        assert!(found.iter().all(|(s, e)| e - s < 50), "{found:?}");
    }

    #[test]
    fn a_file_that_fits_is_one_chunk() {
        let text = "a: 1\nb:\n  - x\n";
        assert_eq!(ranges(text, 50), [(1, 3)]);
    }

    #[test]
    fn chunks_are_cut_between_top_level_keys() {
        let text = format!("{}{}{}", entry("a", 20), entry("b", 20), entry("c", 20));
        assert_eq!(ranges(&text, 50), [(1, 40), (41, 60)]);
    }

    #[test]
    fn a_comment_above_a_key_stays_with_it() {
        let text = format!(
            "{}# the second\n{}{}",
            entry("a", 30),
            entry("b", 30),
            entry("c", 5)
        );
        assert_eq!(ranges(&text, 50), [(1, 30), (31, 66)]);
    }

    #[test]
    fn a_document_marker_starts_the_chunk_it_precedes() {
        let text = format!("{}---\n{}", entry("a", 30), entry("b", 30));
        assert_eq!(ranges(&text, 50), [(1, 30), (31, 61)]);
    }

    #[test]
    fn a_marker_inside_a_block_scalar_or_a_toml_string_is_no_document_boundary() {
        let mut yaml = String::from("a: 1\nnote: |\n  first\n  ---\n  last\n");
        yaml.push_str(&entry("b", 20));
        // an indented marker is text, and the first four lines stay with their key
        assert_eq!(ranges(&yaml, 50), [(1, 25)]);
        let mut toml = String::from("[a]\ntext = \"\"\"\nfirst\n---\nlast\n\"\"\"\n");
        for i in 0..20 {
            toml.push_str(&format!("k{i} = {i}\n"));
        }
        assert_eq!(toml_ranges(&toml, 50), [(1, 26)]);
        // a long one is cut by size, never at its marker
        let long: String = (0..60)
            .map(|i| format!("k{i} = {i}\n"))
            .collect::<String>()
            .replacen("k30", "---\nk30", 1);
        let text = format!("[a]\ns = \"\"\"\n{long}\"\"\"\n");
        for (start, _) in toml_ranges(&text, 50) {
            assert_ne!(text.lines().nth(start - 1), Some("---"));
        }
    }

    #[test]
    fn two_documents_are_not_joined_in_one_chunk() {
        let text = format!("{}---\n{}", entry("a", 20), entry("b", 20));
        assert_eq!(ranges(&text, 50), [(1, 20), (21, 41)]);
        let short = format!("{}---\n{}", entry("a", 3), entry("b", 20));
        assert_eq!(ranges(&short, 50), [(1, 24)]);
    }

    #[test]
    fn top_level_list_items_are_cut_apart() {
        let mut text = String::new();
        for i in 0..6 {
            text.push_str(&format!("- name: n{i}\n"));
            for j in 0..14 {
                text.push_str(&format!("  k{j}: v\n"));
            }
        }
        assert_eq!(ranges(&text, 50), [(1, 45), (46, 90)]);
    }

    #[test]
    fn a_key_longer_than_the_window_is_cut_at_its_next_level() {
        let text = format!(
            "name: ci\njobs:\n{}{}{}",
            entry("  one", 30).replace("\n  ", "\n    "),
            entry("  two", 30).replace("\n  ", "\n    "),
            entry("  three", 30).replace("\n  ", "\n    ")
        );
        let found = ranges(&text, 50);
        assert_eq!(found, [(1, 32), (33, 62), (63, 92)]);
    }

    #[test]
    fn small_neighbours_across_a_long_entry_are_packed_together() {
        let mut text = String::from("outer:\n");
        for i in 0..6 {
            text.push_str(&format!("  c{i}:\n"));
            for j in 0..11 {
                text.push_str(&format!("    k{j}: v\n"));
            }
        }
        text.push_str("z:\n  a: 1\n");
        let found = ranges(&text, 50);
        for pair in found.windows(2) {
            assert!(pair[1].1 - pair[0].0 + 1 > 50, "{found:?}");
        }
    }
    #[test]
    fn a_block_scalar_is_cut_in_pieces_with_no_line_lost() {
        let mut text = String::from("run: |\n");
        for i in 0..120 {
            text.push_str(&format!("  echo {i}\n"));
        }
        let found = ranges(&text, 50);
        assert!(found.len() >= 3, "{found:?}");
        assert_eq!(found[0].0, 1);
        assert_eq!(found.last().unwrap().1, 121);
        for pair in found.windows(2) {
            assert_eq!(pair[0].1 + 1, pair[1].0, "{found:?}");
        }
        assert!(found.iter().all(|(s, e)| e - s < 50), "{found:?}");
    }

    #[test]
    fn random_lines_are_cut_without_losing_a_line_or_a_boundary() {
        let pieces = [
            "key: value",
            "  child: 1",
            "    deep: 2",
            "\tTabbed: 3",
            "- item",
            "  - nested",
            "-",
            "---",
            "--- !tag",
            "...",
            "# comment",
            "",
            "  ",
            "run: |",
            "  echo hi",
            "    more",
            "x: &a [1, 2]",
            "y: *a",
            "[table]",
            "[[bin]]",
            "name = \"x\"",
            "}",
            "]",
            "\"quoted: key\": 1",
            "? complex",
            ": value",
            "key:    ",
            "\r",
            "é: 1",
        ];
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut step = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state as usize) % bound
        };
        for round in 0..3_000 {
            let count = 1 + step(40);
            let lines: Vec<&str> = (0..count).map(|_| pieces[step(pieces.len())]).collect();
            let text = lines.join(if round % 2 == 0 { "\n" } else { "\r\n" });
            let max = 1 + step(8);
            for toml in [false, true] {
                let chunks = match toml {
                    true => chunk_toml(&text, max, 4, 1),
                    false => chunk(&text, max, 4, 1),
                };
                let Some(chunks) = chunks else {
                    assert!(text.lines().next().is_none(), "{text:?}");
                    continue;
                };
                let source: Vec<&str> = text.lines().collect();
                let mut covered = vec![false; source.len()];
                for c in &chunks {
                    assert!(1 <= c.start_line && c.start_line <= c.end_line, "{text:?}");
                    assert!(c.end_line <= source.len(), "{text:?}");
                    let range = c.start_line - 1..c.end_line;
                    covered[range.clone()].fill(true);
                    assert!(!c.text.trim().is_empty(), "{text:?}");
                }
                for (i, line) in source.iter().enumerate() {
                    assert!(
                        covered[i] || line.trim().is_empty(),
                        "line {} lost in {text:?} (toml {toml}, max {max}): {chunks:?}",
                        i + 1,
                        chunks = chunks
                            .iter()
                            .map(|c| (c.start_line, c.end_line))
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
    }
}
