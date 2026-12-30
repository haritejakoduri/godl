//! Numbered links: "photo[01-50].jpg" stands for photo01.jpg to
//! photo50.jpg, "[a-f]" for letters, and "[0-100:10]" for every tenth.

use anyhow::{Result, bail};

use crate::jobreq;

/// More than this is most likely a slip.
pub const MOST: usize = 1000;

/// Any of them, by its number.
type Name = Box<dyn Fn(usize) -> String>;

/// What one pair of brackets stands for, and how many that is.
fn range(inside: &str) -> Option<(usize, Name)> {
    let (range, step) = match inside.split_once(':') {
        Some((range, step)) => (range, step.parse::<u64>().ok().filter(|s| *s > 0)?),
        None => (inside, 1),
    };
    let (from, to) = range.split_once('-')?;
    let digits = |s: &str| (1..=15).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let many = |a: u64, b: u64| (a < b).then(|| usize::try_from((b - a) / step).map_or(usize::MAX, |n| n.saturating_add(1)));
    if digits(from) && digits(to) {
        let (a, b) = (from.parse::<u64>().ok()?, to.parse().ok()?);
        // "[1-10]" has no zeros in front, "[01-10]" has.
        let width = if from.starts_with('0') { from.len() } else { 1 };
        return Some((many(a, b)?, Box::new(move |n| format!("{:0width$}", a + n as u64 * step))));
    }
    let letter = |s: &str| if let [b] = s.as_bytes() { b.is_ascii_alphabetic().then_some(*b) } else { None };
    let (a, b) = (letter(from)?, letter(to)?);
    if a.is_ascii_uppercase() != b.is_ascii_uppercase() {
        return None;
    }
    Some((many(a.into(), b.into())?, Box::new(move |n| char::from((u64::from(a) + n as u64 * step) as u8).to_string())))
}

/// The links that one stands for, or `None` if it's an ordinary one. Only
/// what's clearly a range counts, and never in the server's name, where
/// brackets are around an address.
pub fn links(link: &str) -> Result<Option<Vec<String>>> {
    let link = link.trim();
    if !jobreq::is_direct(link) {
        return Ok(None);
    }
    let start = link.find("://").map_or(0, |i| i + 3);
    let Some(path) = link[start..].find(['/', '?']).map(|i| start + i) else { return Ok(None) };
    let (mut parts, mut rest, mut count) = (vec![], &link[path..], 1usize);
    let mut plain = link[..path].to_string();
    while let Some(open) = rest.find('[') {
        let end = rest[open..].find(']').map(|i| open + i);
        let Some((end, (n, name))) = end.and_then(|end| Some((end, range(&rest[open + 1..end])?))) else {
            plain += &rest[..=open];
            rest = &rest[open + 1..];
            continue;
        };
        plain += &rest[..open];
        parts.push((std::mem::take(&mut plain), n, name));
        count = count.saturating_mul(n);
        rest = &rest[end + 1..];
    }
    if parts.is_empty() {
        return Ok(None);
    }
    if count > MOST {
        bail!("that’s more than {MOST} links at once; take a smaller range");
    }
    plain += rest;
    // The last range counts fastest.
    let one = |i: usize| {
        let (mut i, mut link) = (i, plain.clone());
        for (before, n, name) in parts.iter().rev() {
            link = format!("{before}{}{link}", name(i % n));
            i /= n;
        }
        link
    };
    Ok(Some((0..count).map(one).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(link: &str) -> Vec<String> {
        links(link).unwrap().unwrap_or_default()
    }

    #[test]
    fn a_range_stands_for_its_links() {
        let all = of("https://h/photo[01-50].jpg");
        assert_eq!(
            (all.len(), &*all[0], &*all[8], &*all[49]),
            (50, "https://h/photo01.jpg", "https://h/photo09.jpg", "https://h/photo50.jpg")
        );
        assert_eq!(of("https://h/[8-11]"), ["https://h/8", "https://h/9", "https://h/10", "https://h/11"]);
        assert_eq!(of("https://h/[098-100].ts"), ["https://h/098.ts", "https://h/099.ts", "https://h/100.ts"]);
        assert_eq!(of("https://h/x[a-c].zip"), ["https://h/xa.zip", "https://h/xb.zip", "https://h/xc.zip"]);
        assert_eq!(of("https://h/x[0-100:50]"), ["https://h/x0", "https://h/x50", "https://h/x100"]);
        assert_eq!(of("https://h/x[a-f:4]"), ["https://h/xa", "https://h/xe"]);
        assert_eq!(of("https://h?n=[1-2]"), ["https://h?n=1", "https://h?n=2"]);
        assert_eq!(of("ftp://h/[1-2]/[a-b]"), ["ftp://h/1/a", "ftp://h/1/b", "ftp://h/2/a", "ftp://h/2/b"]);
    }

    #[test]
    fn other_brackets_are_left_alone() {
        for link in [
            "http://[2001:db8::1]:80/a.iso",
            "http://[2001:db8::1-2]/a.iso",
            "http://[1-9]",
            "https://h/a[1].jpg",
            "https://h/a[x-265].mkv",
            "https://h/a[10-1].jpg",
            "https://h/a[5-5].jpg",
            "https://h/a[a-Z].jpg",
            "https://h/a[1-9:0].jpg",
            "https://h/a[-9].jpg",
            "https://h/a[1-9",
            "https://h/%5B1-9%5D",
            "https://h/q?filter[name]=a-b",
            "magnet:?xt=urn:btih:abc&dn=[1-9]",
            "/home/me/[1-9].torrent",
        ] {
            assert_eq!(links(link).unwrap(), None, "{link}");
        }
        assert_eq!(of("http://[::1]:80/[Group] a[1-2]"), ["http://[::1]:80/[Group] a1", "http://[::1]:80/[Group] a2"]);
    }

    #[test]
    fn too_many_are_refused() {
        assert_eq!(of("https://h/[1-1000]").len(), 1000);
        for link in ["https://h/[0-1000]", "https://h/[1-999999999999999]", "https://h/[1-100]/[1-11]"] {
            assert!(links(link).unwrap_err().to_string().contains("1000"), "{link}");
        }
    }
}
