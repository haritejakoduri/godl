//! Which of a torrent's files to download, as `--files` spells it.

use anyhow::{Result, bail};

#[derive(Clone, Debug, PartialEq)]
enum Item {
    /// 1-based, inclusive.
    Range(usize, usize),
    /// Matched against the full path and the base name.
    Glob(String),
}

/// A parsed `--files` value. Empty selects everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection(Vec<Item>);

impl Selection {
    /// Parses a comma-separated list of 1-based file numbers ("3"),
    /// ranges ("5-9") and glob patterns ("*.mkv", "Season 1/*").
    pub fn parse(spec: &str) -> Result<Self> {
        let mut items = vec![];
        for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            if let Some((lo, hi)) = parse_range(part) {
                if lo < 1 || hi < lo {
                    bail!("--files: invalid file number or range {part:?} (files are numbered from 1)");
                }
                items.push(Item::Range(lo, hi));
            } else if glob_match(part, "").is_none() {
                bail!("--files: bad pattern {part:?}");
            } else {
                items.push(Item::Glob(part.into()));
            }
        }
        Ok(Self(items))
    }

    pub fn is_everything(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any file is named by number, which only means something
    /// against the torrent's own file order.
    pub fn uses_numbers(&self) -> bool {
        self.0.iter().any(|i| matches!(i, Item::Range(..)))
    }

    /// Whether the file numbered `number` (from 1) at `path` is selected.
    pub fn matches(&self, number: usize, path: &str) -> bool {
        let base = path.rsplit('/').next().unwrap_or(path);
        self.is_everything()
            || self.0.iter().any(|i| match i {
                Item::Range(lo, hi) => (*lo..=*hi).contains(&number),
                Item::Glob(g) => glob_match(g, path) == Some(true) || glob_match(g, base) == Some(true),
            })
    }

    /// The spec choosing exactly the marked files: "" for all of them,
    /// else with runs as ranges, so a season pack's choice stays short.
    pub fn spec(chosen: &[bool]) -> String {
        if chosen.iter().all(|c| *c) {
            return String::new();
        }
        let mut parts = vec![];
        let mut i = 0;
        while i < chosen.len() {
            let run = chosen[i..].iter().take_while(|c| **c).count();
            match run {
                0 => i += 1,
                1 => parts.push(format!("{}", i + 1)),
                n => parts.push(format!("{}-{}", i + 1, i + n)),
            }
            i += run;
        }
        parts.join(",")
    }
}

/// `None` for anything not shaped like "N" or "N-M".
fn parse_range(part: &str) -> Option<(usize, usize)> {
    match part.split_once('-') {
        Some((lo, hi)) => Some((lo.trim().parse().ok()?, hi.trim().parse().ok()?)),
        None => part.parse().ok().map(|n| (n, n)),
    }
}

/// Shell-style matching where `*` and `?` don't cross a `/`, with `[a-z]`,
/// `[^a-z]` and `\` escapes. `None` if the pattern is malformed.
fn glob_match(pattern: &str, name: &str) -> Option<bool> {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // Malformed is malformed whatever the name.
    let mut i = 0;
    while i < p.len() {
        i = token(&p, i)?.1;
    }
    Some(matches(&p, &n))
}

enum Token {
    Star,
    Any,
    Char(char),
    Class { negated: bool, ranges: Vec<(char, char)> },
}

fn token(p: &[char], i: usize) -> Option<(Token, usize)> {
    let escaped = |i: usize| match p.get(i)? {
        '\\' => Some((*p.get(i + 1)?, i + 2)),
        c => Some((*c, i + 1)),
    };
    Some(match p[i] {
        '*' => (Token::Star, i + 1),
        '?' => (Token::Any, i + 1),
        '[' => {
            let mut at = i + 1;
            let negated = p.get(at) == Some(&'^');
            at += negated as usize;
            let mut ranges = vec![];
            loop {
                if p.get(at) == Some(&']') && !ranges.is_empty() {
                    break (Token::Class { negated, ranges }, at + 1);
                }
                if matches!(p.get(at)?, ']' | '-') {
                    return None;
                }
                let (lo, next) = escaped(at)?;
                at = next;
                let mut hi = lo;
                if p.get(at) == Some(&'-') {
                    (hi, at) = escaped(at + 1)?;
                }
                ranges.push((lo, hi));
            }
        }
        _ => {
            let (c, next) = escaped(i)?;
            (Token::Char(c), next)
        }
    })
}

fn matches(p: &[char], n: &[char]) -> bool {
    let (mut pi, mut ni) = (0, 0);
    // Where to retry from: just past the last star, and one character on.
    let mut star: Option<(usize, usize)> = None;
    loop {
        let step = if pi < p.len() { token(p, pi) } else { None };
        let ok = match step {
            None if ni == n.len() => return true,
            None => false,
            Some((Token::Star, next)) => {
                star = Some((next, ni));
                pi = next;
                continue;
            }
            Some((t, next)) => {
                let hit = n.get(ni).is_some_and(|c| match &t {
                    Token::Any => *c != '/',
                    Token::Char(x) => c == x,
                    Token::Class { negated, ranges } => *c != '/' && ranges.iter().any(|(a, b)| (a..=b).contains(&c)) != *negated,
                    Token::Star => unreachable!(),
                });
                if hit {
                    pi = next;
                    ni += 1;
                }
                hit
            }
        };
        if ok {
            continue;
        }
        match star {
            Some((after, at)) if at < n.len() && n[at] != '/' => {
                star = Some((after, at + 1));
                (pi, ni) = (after, at + 1);
            }
            _ => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_ranges_and_globs() {
        let s = Selection::parse("1, 4-5, *.mkv, Extras/*").unwrap();
        for (n, path, want) in [
            (1, "readme.txt", true),
            (2, "sample.txt", false),
            (4, "a.txt", true),
            (5, "b.txt", true),
            (6, "c.txt", false),
            (9, "Season 1/E01.mkv", true),
            (10, "Extras/interview.mp4", true),
            (11, "Other/interview.mp4", false),
        ] {
            assert_eq!(s.matches(n, path), want, "{n} {path}");
        }
        assert!(s.uses_numbers());
        assert!(!Selection::parse("*.mkv").unwrap().uses_numbers());
    }

    #[test]
    fn blank_selects_everything() {
        let s = Selection::parse("  , ").unwrap();
        assert!(s.is_everything() && s.matches(7, "anything"));
    }

    #[test]
    fn invalid_ones_are_refused() {
        for bad in ["0", "5-2", "[", "a[]", "x\\"] {
            assert!(Selection::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn globs() {
        for (p, n, want) in [
            ("*", "a/b", false),
            ("*/*", "a/b", true),
            ("a*c*e", "abcde", true),
            ("a*c*e", "abcdf", false),
            ("?.t[xyz]t", "a.txt", true),
            ("[^a-c]", "d", true),
            ("[^a-c]", "b", false),
            ("\\*x", "*x", true),
            ("*.mkv", ".mkv", true),
            ("", "a", false),
        ] {
            assert_eq!(glob_match(p, n), Some(want), "{p} {n}");
        }
    }

    #[test]
    fn specs_round_trip() {
        for (chosen, want) in [
            (vec![true, true, true], ""),
            (vec![true, false, true], "1,3"),
            (vec![true, true, true, false, true, true], "1-3,5-6"),
            (vec![false, false, true], "3"),
        ] {
            let spec = Selection::spec(&chosen);
            assert_eq!(spec, want);
            let s = Selection::parse(&spec).unwrap();
            for (i, c) in chosen.iter().enumerate() {
                assert_eq!(s.matches(i + 1, "f"), *c);
            }
        }
    }
}
