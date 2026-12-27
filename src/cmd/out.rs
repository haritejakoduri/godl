//! What commands print.

use std::{
    io::{IsTerminal, Stdout, Write},
    sync::Mutex,
};

/// Prints rows in aligned columns.
pub fn table(header: &[&str], rows: Vec<Vec<String>>) {
    print!("{}", render(header, rows));
}

fn render(header: &[&str], mut rows: Vec<Vec<String>>) -> String {
    rows.insert(0, header.iter().map(|h| h.to_string()).collect());
    for cell in rows.iter_mut().flatten() {
        // An error message may span lines.
        *cell = cell.lines().map(str::trim).collect::<Vec<_>>().join(" ");
    }
    let len = |s: &String| s.chars().count();
    let widths: Vec<usize> = (0..header.len()).map(|i| rows.iter().map(|r| len(&r[i])).max().unwrap_or(0)).collect();
    let mut out = String::new();
    for r in &rows {
        for (i, cell) in r.iter().enumerate() {
            out.push_str(cell);
            if i + 1 < r.len() {
                out.push_str(&" ".repeat(widths[i] + 2 - len(cell)));
            }
        }
        out.push('\n');
    }
    out
}

/// Shows the progress of a long install. On a terminal each line replaces
/// the last; in a pipe or a log they're printed one after another.
pub struct StatusLine<W = Stdout> {
    tty: bool,
    indent: &'static str,
    /// And whether a line is on screen with no newline after it.
    out: Mutex<(W, bool)>,
}

impl StatusLine {
    pub fn new(indent: &'static str) -> Self {
        let out = std::io::stdout();
        Self { tty: out.is_terminal(), indent, out: Mutex::new((out, false)) }
    }
}

impl<W: Write> StatusLine<W> {
    pub fn print(&self, msg: &str) {
        let (w, open) = &mut *self.out.lock().unwrap();
        let _ = if self.tty {
            *open = true;
            // Cleared first, since the new line may be shorter.
            write!(w, "\r\x1b[2K{}{msg}", self.indent).and_then(|()| w.flush())
        } else {
            writeln!(w, "{}{msg}", self.indent)
        };
    }

    /// Ends the line. Call it before printing anything else.
    pub fn finish(&self) {
        let (w, open) = &mut *self.out.lock().unwrap();
        if std::mem::take(open) {
            let _ = writeln!(w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(tty: bool, f: impl Fn(&StatusLine<Vec<u8>>)) -> String {
        let s = StatusLine { tty, indent: "  ", out: Mutex::new((vec![], false)) };
        f(&s);
        String::from_utf8(s.out.into_inner().unwrap().0).unwrap()
    }

    #[test]
    fn status_lines() {
        let two = |s: &StatusLine<Vec<u8>>| {
            s.print("a long line");
            s.print("done");
            s.finish();
            s.finish();
        };
        assert_eq!(written(false, two), "  a long line\n  done\n");
        assert_eq!(written(true, two), "\r\x1b[2K  a long line\r\x1b[2K  done\n");
        assert_eq!(written(true, |s| s.finish()), "");
    }

    #[test]
    fn tables_line_up() {
        let rows = vec![vec!["é".into(), "failed: a\n b".into(), "x".into()], vec!["long".into(), String::new(), "y".into()]];
        assert_eq!(render(&["ID", "STATUS", "S"], rows), "ID    STATUS       S\né     failed: a b  x\nlong               y\n");
    }
}
