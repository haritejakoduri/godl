//! The quality presets offered for yt-dlp downloads, shared by every
//! front end.

use url::Url;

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

/// Where a link leads to a video or a sound, and not to a file. The web page
/// has the same list.
const SITES: &str = "youtube.com youtu.be vimeo.com dailymotion.com dai.ly twitch.tv kick.com tiktok.com instagram.com facebook.com fb.watch \
    twitter.com x.com bsky.app reddit.com redd.it pinterest.com pin.it snapchat.com linkedin.com 9gag.com vk.com vkvideo.ru \
    ok.ru weibo.com douyin.com xiaohongshu.com likee.video soundcloud.com bandcamp.com mixcloud.com jiosaavn.com bilibili.com \
    b23.tv nicovideo.jp rumble.com odysee.com bitchute.com streamable.com loom.com ted.com tumblr.com flickr.com imgur.com";

pub fn is_video(link: &Url) -> bool {
    let of = |host: &str, site: &str| host.strip_suffix(site).is_some_and(|sub| sub.is_empty() || sub.ends_with('.'));
    let picture = |path: &str| [".jpg", ".jpeg", ".png", ".gif", ".webp"].iter().any(|e| path.to_lowercase().ends_with(e));
    link.host_str().is_some_and(|h| SITES.split(' ').any(|s| of(h, s))) && !picture(link.path())
}

/// Whether it's to one video, and names the list that's in as well.
pub fn in_list(link: &Url) -> bool {
    let has = |name| link.query_pairs().any(|(n, _)| n == name);
    has("list") && (has("v") || link.host_str().is_some_and(|h| h.trim_start_matches("www.") == "youtu.be" && link.path().len() > 1))
}

/// Whether such a link is for the video alone, where nobody said. An album's
/// is had from any of its songs, and is for all of them.
pub fn is_for_one(link: &str) -> bool {
    Url::parse(link).is_ok_and(|u| in_list(&u) && !u.query_pairs().any(|(n, v)| n == "list" && v.starts_with(crate::songs::ALBUM)))
}

/// Whether it's to a list or a channel, as far as a link tells.
pub fn is_list(link: &str) -> bool {
    let Ok(link) = Url::parse(link) else { return false };
    let mut parts = link.path_segments().into_iter().flatten().filter(|p| !p.is_empty());
    let one = ["watch", "shorts", "live", "status", "video", "videos", "reel", "p"];
    link.query_pairs().any(|(n, _)| n == "list")
        || match (parts.next(), parts.next()) {
            (Some(p), second) if p.starts_with('@') => second.is_none_or(|s| s != "video" && s != "photo"),
            (Some("playlist" | "playlists" | "channel" | "c" | "user" | "showcase" | "album"), _) => true,
            (Some(p), Some("sets" | "albums" | "playlists")) => !one.contains(&p),
            _ => false,
        }
}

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
    fn the_page_knows_the_same_sites() {
        let page = include_str!("webui/static/app.js");
        let from = page.find("const VIDEO_SITES = ").unwrap();
        let list = &page[from..from + page[from..].find(';').unwrap()];
        let sites: String = list.split('\'').skip(1).step_by(2).filter(|s| *s != " ").collect();
        assert_eq!(sites, SITES);
    }

    #[test]
    fn links_to_videos_are_told_from_files() {
        let is = |link: &str| (is_video(&Url::parse(link).unwrap()), in_list(&Url::parse(link).unwrap()));
        assert_eq!(is("https://www.YouTube.com/watch?v=1"), (true, false));
        assert_eq!(is("https://youtu.be/abc?list=2"), (true, true));
        assert_eq!(is("https://m.youtube.com/watch?v=1&list=2"), (true, true));
        assert_eq!(is("https://youtube.com/playlist?list=2"), (true, false), "it's the list itself");
        assert_eq!(is("https://notyoutube.com/watch?v=1"), (false, false));
        assert_eq!(is("https://i.redd.it/cat.JPG"), (false, false));
    }

    #[test]
    fn a_link_to_a_song_of_an_album_is_for_the_album() {
        assert!(!is_for_one("https://music.youtube.com/watch?v=ODKPweXQ51w&list=OLAK5uy_m-BaFj"));
        assert!(is_for_one("https://music.youtube.com/watch?v=ODKPweXQ51w&list=PL1"));
        assert!(!is_for_one("https://music.youtube.com/playlist?list=PL1") && !is_for_one("https://youtu.be/a"));
    }

    #[test]
    fn lists_are_told_from_single_videos() {
        for list in [
            "youtube.com/playlist?list=2",
            "youtube.com/watch?v=1&list=2",
            "www.youtube.com/@name/videos",
            "youtube.com/channel/UC1",
            "tiktok.com/@name",
            "soundcloud.com/name/sets/x",
        ] {
            assert!(is_list(&format!("https://{list}")), "{list}");
        }
        for one in
            ["youtu.be/a", "youtube.com/watch?v=1", "youtube.com/shorts/a", "tiktok.com/@name/video/7", "vimeo.com/1", "x.com/a/status/2"]
        {
            assert!(!is_list(&format!("https://{one}")), "{one}");
        }
    }

    #[test]
    fn a_preset_orders_and_a_selector_selects() {
        assert_eq!(args(lookup("720p").unwrap().format), ["-S", "res:720"]);
        assert_eq!(args("bv*[height<=720]+ba"), ["-f", "bv*[height<=720]+ba"]);
        assert!(args("").is_empty());
    }
}
