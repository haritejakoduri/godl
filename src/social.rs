//! The quality presets offered for yt-dlp downloads, shared by every
//! front end.

pub struct Preset {
    pub name: &'static str,
    /// A selector as for yt-dlp's -f, or "-S " and an order of preference
    /// (see [`order`]). Empty for its default.
    pub format: &'static str,
    pub description: &'static str,
}

/// The sound alone, which a download takes out of the video where a site
/// has nothing else. AC-3 comes last: few phones and no browser play it, and
/// it can't be taken out without converting it.
pub const AUDIO: &str = "ba[acodec!*=?c-3]/ba/b";

/// In menu order: best first, then descending caps, then special cases.
///
/// "res:720" is the best up to 720p, or the least there is if that's more,
/// going by the shorter side. A selector with a cap on the height would turn
/// down a Reel or TikTok of 720x1280 and whatever doesn't say how high it is.
/// "lang" keeps the smallest from being a dub or an audio description.
pub const PRESETS: &[Preset] = &[
    Preset { name: "best", format: "", description: "Best combined quality (yt-dlp's default)" },
    Preset { name: "1080p", format: "-S res:1080", description: "Cap at 1080p, best audio" },
    Preset { name: "720p", format: "-S res:720", description: "Cap at 720p, best audio" },
    Preset { name: "480p", format: "-S res:480", description: "Cap at 480p, best audio" },
    Preset { name: "worst", format: "-S +res,lang,+size,+br", description: "Lowest quality (quick preview/test)" },
    Preset { name: "audio", format: AUDIO, description: "Audio only, best available quality" },
];

pub fn lookup(name: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.name == name)
}

/// The order of preference a format stands for, if it isn't a selector.
pub fn order(format: &str) -> Option<&str> {
    format.strip_prefix("-S ")
}

/// yt-dlp's arguments for a format.
pub fn args(format: &str) -> Vec<String> {
    match order(format) {
        Some(order) => vec!["-S".into(), order.into()],
        None if format.is_empty() => vec![],
        None => vec!["-f".into(), format.into()],
    }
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

    #[test]
    fn a_preset_orders_and_a_selector_selects() {
        assert_eq!(args(lookup("720p").unwrap().format), ["-S", "res:720"]);
        assert_eq!(args("bv*[height<=720]+ba"), ["-f", "bv*[height<=720]+ba"]);
        assert!(args("").is_empty());
    }
}
