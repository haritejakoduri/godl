//! What kind of file something is, going by its name, and the folder that
//! kind goes in when downloads are sorted.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// The kinds with a folder of their own: a name for the settings, what the
/// folder is called, and the extensions. The page's TYPES has the
/// same, but for a Mac's .dmg: there that's a disc.
const KINDS: &[(&str, &str, &str)] = &[
    ("film", "Videos", "mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob"),
    ("note", "Music", "mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape"),
    ("picture", "Pictures", "jpg jpeg png gif webp avif heic bmp tif tiff svg raw dng cr2 nef psd"),
    ("doc", "Documents", "pdf epub mobi azw3 txt md doc docx odt rtf xls xlsx ods csv ppt pptx odp html json xml srt vtt"),
    ("app", "Apps", "exe msi deb rpm apk appimage flatpak snap pkg jar msix xapk dmg"),
    ("zip", "Archives", "zip tar gz tgz bz2 xz txz zst 7z rar lz lz4 cab"),
];

pub fn is_kind(kind: &str) -> bool {
    KINDS.iter().any(|(k, ..)| *k == kind)
}

/// The kind of a file with this name, if it's one with a folder of its own.
pub fn of(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let ext = ext.to_lowercase();
    KINDS.iter().find(|(_, _, all)| !stem.is_empty() && all.split(' ').any(|e| e == ext)).map(|(k, ..)| *k)
}

/// The kind that most of these files' bytes are.
pub fn of_most<'a>(files: impl IntoIterator<Item = (&'a str, i64)>) -> Option<&'static str> {
    let mut sizes: BTreeMap<Option<&str>, i64> = BTreeMap::new();
    for (name, size) in files {
        *sizes.entry(of(name)).or_default() += size.max(1);
    }
    sizes.into_iter().max_by_key(|(_, size)| *size)?.0
}

/// Where a kind goes: the folder chosen for it, or the usual one in `downloads`.
pub fn folder(kind: &str, chosen: &BTreeMap<String, String>, downloads: &Path) -> PathBuf {
    match (chosen.get(kind), KINDS.iter().find(|(k, ..)| *k == kind)) {
        (Some(dir), _) if !dir.is_empty() => dir.into(),
        (_, Some((_, usual, _))) => downloads.join(usual),
        _ => downloads.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_by_the_extension() {
        for (name, kind) in [
            ("Dawn.MKV", Some("film")),
            ("a.tar.gz", Some("zip")),
            ("Budget 2026.xlsx", Some("doc")),
            ("godl.apk", Some("app")),
            ("mp4", None),
            (".zip", None),
            ("ubuntu.iso", None),
        ] {
            assert_eq!(of(name), kind, "{name}");
        }
        assert_eq!(of_most([("Show/E1.mkv", 900), ("Show/E1.srt", 1), ("Show/cover.jpg", 3)]), Some("film"));
        assert_eq!(of_most([("a.bin", 900), ("b.mp3", 3)]), None);
        assert_eq!(of_most([]), None);
    }

    #[test]
    fn a_chosen_folder_goes_before_the_usual_one() {
        let chosen = BTreeMap::from([("film".to_string(), "/films".to_string()), ("note".into(), String::new())]);
        let at = |kind| folder(kind, &chosen, Path::new("/dl"));
        assert_eq!((at("film"), at("note"), at("other")), ("/films".into(), Path::new("/dl").join("Music"), "/dl".into()));
    }
}
