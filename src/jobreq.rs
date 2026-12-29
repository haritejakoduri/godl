//! Resolves what a new download is and where it lands, the same way for
//! every front end.

use std::{collections::HashSet, fs, path::Path};

use anyhow::{Result, bail};

use crate::{disk, paths};

/// Resolves an output setting to an absolute path. Empty means the
/// Downloads folder. `name`, if any, is for the file inside a folder.
pub fn output_path(output: &str, name: &str) -> Result<String> {
    if !output.is_empty() && (name.is_empty() || names_file(output)) {
        return paths::resolve_output(output);
    }
    let dir = if output.is_empty() { paths::downloads_dir()? } else { output.into() };
    let p = if name.is_empty() { dir } else { dir.join(name) };
    paths::resolve_output(&paths::to_string(&p))
}

/// Whether an output setting says what a file is to be called, and not only
/// the folder it goes in: one that's there, or that's written like one.
pub fn names_file(output: &str) -> bool {
    !output.is_empty() && !output.ends_with(std::path::is_separator) && !disk::wait(|| Path::new(output).is_dir())
}

/// The folder for a video that was asked for the way a file is. What it's
/// called is up to its site.
pub fn video_dir(output: &str) -> Result<String> {
    if names_file(output) {
        bail!(
            "this is a video in pieces, which godl names by itself; give a folder to save it in, ending in {}",
            std::path::MAIN_SEPARATOR
        );
    }
    Ok(output.into())
}

/// What the daemon can open a torrent by: a magnet link or a link to a
/// .torrent as it is, a .torrent file by its full path. The daemon runs in
/// another directory.
pub fn torrent_source(s: &str) -> Result<String> {
    if s.starts_with("magnet:") || is_web(s) { Ok(s.into()) } else { paths::resolve_output(s) }
}

pub fn is_web(s: &str) -> bool {
    ["https://", "http://"].iter().any(|p| s.get(..p.len()).is_some_and(|q| q.eq_ignore_ascii_case(p)))
}

/// Picks each link's destination file, given the name derived for each,
/// which is only used for one link unless [`names_file`]. Several links all
/// land in `output`.
pub fn url_outputs(names: &[String], output: &str) -> Result<Vec<String>> {
    if let [name] = names {
        return Ok(vec![output_path(output, name)?]);
    }
    let dir = std::path::PathBuf::from(output_path(output, "")?);
    disk::wait(|| fs::create_dir_all(&dir))?;
    let mut taken = HashSet::new();
    Ok(names.iter().map(|n| paths::to_string(&dir.join(unique_name(n, &mut taken)))).collect())
}

/// `name`, or "name (2).ext" and so on if this batch already used it.
pub fn unique_name(name: &str, taken: &mut HashSet<String>) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let mut candidate = name.to_string();
    let mut n = 2;
    while !taken.insert(candidate.clone()) {
        candidate = format!("{stem} ({n}){ext}");
        n += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_are_numbered() {
        let mut t = HashSet::new();
        let got: Vec<_> = ["a.zip", "a.zip", "a.zip", "b", "b", ".rc", ".rc"].iter().map(|n| unique_name(n, &mut t)).collect();
        assert_eq!(got, ["a.zip", "a (2).zip", "a (3).zip", "b", "b (2)", ".rc", ".rc (2)"]);
    }

    #[test]
    fn torrents_are_opened_by_link_or_full_path() {
        for link in ["magnet:?xt=urn:btih:abc", "https://a/b.torrent", "HTTP://a/b.torrent"] {
            assert_eq!(torrent_source(link).unwrap(), link);
        }
        assert!(std::path::Path::new(&torrent_source("b.torrent").unwrap()).is_absolute());
    }

    #[test]
    fn several_links_share_a_directory() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("batch");
        let outs = url_outputs(&["a.iso".into(), "a.iso".into()], dir.to_str().unwrap()).unwrap();
        assert_eq!(outs, [paths::to_string(&dir.join("a.iso")), paths::to_string(&dir.join("a (2).iso"))]);
        assert!(dir.is_dir());
        let one = url_outputs(&["a.iso".into()], dir.join("named").to_str().unwrap()).unwrap();
        assert_eq!(one, [paths::to_string(&dir.join("named"))]);
    }

    #[test]
    fn one_link_goes_into_a_folder_too() {
        let t = tempfile::tempdir().unwrap();
        let there = |p: &str| paths::to_string(&t.path().join(p));
        let (dir, new) = (paths::to_string(t.path()), there("new") + "/");
        let to = |output: &str| url_outputs(&["a.iso".into()], output).unwrap().remove(0);
        assert_eq!(to(&dir), there("a.iso"), "one that's there");
        assert_eq!(to(&new), paths::to_string(&t.path().join("new").join("a.iso")), "one that's meant to be");
        assert_eq!(output_path(&new, "").unwrap(), there("new"));
        assert_eq!([names_file(""), names_file(&dir), names_file(&new), names_file(&there("b.iso"))], [false, false, false, true]);
        assert_eq!(video_dir(&new).unwrap(), new);
        assert!(video_dir(&there("b.mp4")).is_err());
    }
}
