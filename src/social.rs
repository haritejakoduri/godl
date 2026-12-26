//! The quality presets offered for yt-dlp downloads, shared by every
//! front end.

pub struct Preset {
    pub name: &'static str,
    /// Passed to yt-dlp's -f verbatim; empty means don't pass -f.
    pub format: &'static str,
    pub description: &'static str,
}

/// In menu order: best first, then descending caps, then special cases.
pub const PRESETS: &[Preset] = &[
    Preset { name: "best", format: "", description: "Best combined quality (yt-dlp's default)" },
    Preset { name: "1080p", format: "bv*[height<=1080]+ba/b[height<=1080]", description: "Cap at 1080p, best audio" },
    Preset { name: "720p", format: "bv*[height<=720]+ba/b[height<=720]", description: "Cap at 720p, best audio" },
    Preset { name: "480p", format: "bv*[height<=480]+ba/b[height<=480]", description: "Cap at 480p, best audio" },
    Preset { name: "worst", format: "worst", description: "Lowest quality (quick preview/test)" },
    Preset { name: "audio", format: "bestaudio/best", description: "Audio only, best available quality" },
];

pub fn lookup(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_complete_and_unique() {
        assert_eq!(PRESETS[0].name, "best");
        assert_eq!(lookup("best").unwrap().format, "");
        assert!(lookup("4k").is_none());
        for (i, p) in PRESETS.iter().enumerate() {
            assert!(!p.description.is_empty());
            assert!(PRESETS[i + 1..].iter().all(|q| q.name != p.name));
        }
    }
}
