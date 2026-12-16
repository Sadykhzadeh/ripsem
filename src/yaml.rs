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
    cut(text, max_lines, window, overlap, indent)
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
    cut(text, max_lines, window, overlap, toml_indent)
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
    level: fn(&str) -> Option<usize>,
) -> Option<Vec<Chunk>> {
    let lines: Vec<&str> = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .collect();
    if lines.is_empty() {
        return None;
    }
    let mut cutter = Cutter {
        ind: lines.iter().map(|l| level(l)).collect(),
        closer: lines
            .iter()
            .map(|l| l.trim_start().starts_with(['}', ']', ')']))
            .collect(),
        lead: lines.iter().map(|l| is_lead(l)).collect(),
        lines: &lines,
        max: max_lines.max(1),
        window,
        overlap,
        out: Vec::new(),
    };
    cutter.pieces(0, 0, lines.len());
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
    fn packed(self) -> Vec<Chunk> {
        let mut out: Vec<Chunk> = Vec::new();
        for chunk in self.out {
            let joins = out.last().is_some_and(|last| {
                chunk.start_line > last.end_line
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
}
