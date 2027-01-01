//! What kind of file something is, going by its name, and the folder that
//! kind goes in when downloads are sorted.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Every kind there is, with its extensions. The page has the same in its
/// TYPES (webui/static/app.js), and the Android app those of film and sound
/// in Files.java.
pub const TYPES: &[(&str, &str)] = &[
    (
        "film",
        "mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob \
         divx xvid asf f4v m1v m2v mpe m2p m2t mts tp trp evo mk3d mxf rm rmvb ogm qt dv 3g2 3gpp wtv amv",
    ),
    (
        "note",
        "mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape \
         aif aifc mka weba m4r mp2 mpa ac3 eac3 ec3 dts dtshd thd mlp amr awb caf au w64 wv tta tak shn mpc spx dsf dff ra",
    ),
    ("picture", "jpg jpeg png gif webp avif heic bmp tif tiff svg raw dng cr2 nef psd"),
    ("zip", "zip tar gz tgz bz2 xz txz zst 7z rar lz lz4 cab"),
    ("disc", "iso img dmg vhd vhdx vmdk qcow2 wim"),
    ("app", "exe msi deb rpm apk appimage flatpak snap pkg jar msix xapk"),
    ("doc", "pdf epub mobi azw3 txt md doc docx odt rtf xls xlsx ods csv ppt pptx odp html json xml srt vtt"),
];

/// Those with a folder of their own, and what it's called.
pub const FOLDERS: &[(&str, &str)] =
    &[("film", "Videos"), ("note", "Music"), ("picture", "Pictures"), ("doc", "Documents"), ("app", "Apps"), ("zip", "Archives")];

/// Source files are called this too: a device tree is a .dts, and
/// TypeScript an .mts. One that comes by itself stays where it is.
const DOUBTFUL: &[&str] = &["dts", "mts"];

pub fn is_kind(kind: &str) -> bool {
    FOLDERS.iter().any(|(k, _)| *k == kind)
}

/// What comes after the last dot, in small letters.
pub fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

/// What a file with this name is, folder or not.
pub fn type_of(name: &str) -> Option<&'static str> {
    let ext = extension(name);
    TYPES.iter().find(|(_, all)| all.split_ascii_whitespace().any(|e| e == ext)).map(|(k, _)| *k)
}

/// Whether it's named like something to play.
pub fn is_media(name: &str) -> bool {
    matches!(type_of(name), Some("film" | "note"))
}

/// Whether it's one of those with only sound in it.
pub fn is_sound(name: &str) -> bool {
    type_of(name) == Some("note")
}

/// The kind of a file with this name, if it's one with a folder of its own.
pub fn of(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    match type_of(name).filter(|_| !stem.is_empty())? {
        // It holds a Mac's app.
        "disc" if ext.eq_ignore_ascii_case("dmg") => Some("app"),
        kind => is_kind(kind).then_some(kind),
    }
}

/// The same for a file that comes by itself, unless its name may well mean
/// something else.
pub fn of_one(name: &str) -> Option<&'static str> {
    of(name).filter(|_| !DOUBTFUL.contains(&&extension(name)[..]))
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
    match (chosen.get(kind), FOLDERS.iter().find(|(k, _)| *k == kind)) {
        (Some(dir), _) if !dir.is_empty() => dir.into(),
        (_, Some((_, usual))) => downloads.join(usual),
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
            ("godl.dmg", Some("app")),
            ("Dawn.divx", Some("film")),
            ("Track 01.APE", Some("note")),
            ("clip.ts", Some("film")),
        ] {
            assert_eq!(of(name), kind, "{name}");
        }
        assert_eq!(of_most([("Show/E1.mkv", 900), ("Show/E1.srt", 1), ("Show/cover.jpg", 3)]), Some("film"));
        assert_eq!(of_most([("a.bin", 900), ("b.mp3", 3)]), None);
        assert_eq!(of_most([]), None);
    }

    #[test]
    fn what_plays() {
        for name in ["a.mkv", "a.Divx", "a.rmvb", "a.mts", "a.vob", "a.3gp"] {
            assert!(is_media(name) && !is_sound(name), "{name}");
        }
        for name in ["a.mp3", "a.MKA", "a.dts", "a.amr", "a.ape", "a.wma", "a.aiff"] {
            assert!(is_media(name) && is_sound(name), "{name}");
        }
        for name in ["a.srt", "a.jpg", "a.zip", "mp3", ""] {
            assert!(!is_media(name) && !is_sound(name), "{name}");
        }
    }

    /// The browser button has fewer: links to a script aren't for it.
    #[test]
    fn the_browser_button_agrees() {
        let js = include_str!("../extension/page.js");
        for (kind, _) in &TYPES[..2] {
            let (_, rest) = js.split_once(&format!("\n    {kind}: '")).unwrap();
            for ext in rest.split_once('\'').unwrap().0.split(' ') {
                assert_eq!(type_of(&format!("a.{ext}")), Some(*kind), "{ext}");
            }
        }
    }

    /// Of an extension in two kinds, only the first would count.
    #[test]
    fn each_extension_is_of_one_kind() {
        let mut all: Vec<_> = TYPES.iter().flat_map(|(_, all)| all.split_ascii_whitespace()).collect();
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
    }

    #[test]
    fn source_files_arent_taken_for_music() {
        for name in ["board.dts", "index.mts"] {
            assert_eq!((of_one(name), of(name).is_some()), (None, true), "{name}");
        }
        assert_eq!(of_one("Dawn.mkv"), Some("film"));
        assert_eq!(of_most([("CD/01.dts", 900), ("CD/cover.jpg", 1)]), Some("note"));
    }

    /// The Android app gives other apps a file with what it is.
    #[test]
    fn the_android_app_has_the_same() {
        let java = include_str!("../android/java/io/github/haritejakoduri/godl/Files.java");
        for (name, kind) in [("FILM", "film"), ("SOUND", "note")] {
            let (_, all) = TYPES.iter().find(|(k, _)| *k == kind).unwrap();
            assert!(java.contains(&format!("String {name} = \" {all} \";")), "{kind}: {all}");
        }
    }

    #[test]
    fn a_chosen_folder_goes_before_the_usual_one() {
        let chosen = BTreeMap::from([("film".to_string(), "/films".to_string()), ("note".into(), String::new())]);
        let at = |kind| folder(kind, &chosen, Path::new("/dl"));
        assert_eq!((at("film"), at("note"), at("other")), ("/films".into(), Path::new("/dl").join("Music"), "/dl".into()));
    }
}
