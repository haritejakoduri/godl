//! Resolves where a new download lands, the same way for every front end.

use std::{collections::HashSet, fs};

use anyhow::Result;

use crate::paths;

/// Resolves an output setting to an absolute path. Empty means the
/// Downloads folder, with `name` (if any) as the file inside it.
pub fn output_path(output: &str, name: &str) -> Result<String> {
    if !output.is_empty() {
        return paths::resolve_output(output);
    }
    let dir = paths::downloads_dir()?;
    let p = if name.is_empty() { dir } else { dir.join(name) };
    paths::resolve_output(&paths::to_string(&p))
}

/// Picks each link's destination file, given the name derived for each.
/// One link treats `output` as a file path; several treat it as the
/// directory they all land in.
pub fn url_outputs(names: &[String], output: &str) -> Result<Vec<String>> {
    if let [name] = names {
        return Ok(vec![output_path(output, name)?]);
    }
    let dir = std::path::PathBuf::from(output_path(output, "")?);
    fs::create_dir_all(&dir)?;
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
    fn several_links_share_a_directory() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("batch");
        let outs = url_outputs(&["a.iso".into(), "a.iso".into()], dir.to_str().unwrap()).unwrap();
        assert_eq!(outs, [paths::to_string(&dir.join("a.iso")), paths::to_string(&dir.join("a (2).iso"))]);
        assert!(dir.is_dir());
        let one = url_outputs(&["a.iso".into()], dir.join("named").to_str().unwrap()).unwrap();
        assert_eq!(one, [paths::to_string(&dir.join("named"))]);
    }
}
