//! Why a video site didn't hand something over, told from what yt-dlp says
//! of it. Its advice is meant for a command line, and is the same for all.

use serde::Serialize;
use url::Url;

use crate::store::{Job, JobStatus, JobType};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Refused {
    /// The site takes godl for a bot, or for too many of them.
    Bot,
    /// It's only for those with an account, or with the right one.
    Account,
}

/// What begins as these is for whoever has an account there.
const ACCOUNT: [&str; 28] = [
    "private video",
    "video is private",
    "playlist is private",
    "join this channel",
    "members-only",
    "members only",
    "this channel's members",
    "premium members",
    "subscribers only",
    "requires payment",
    "confirm your age",
    "age-restricted",
    "age restricted",
    "inappropriate for some users",
    "registered users",
    "login required",
    "requires login",
    "log in",
    "logged in",
    "logged-in",
    "sign in",
    "requires authentication",
    "use --cookies",
    "use --username",
    "use --netrc",
    "account cookies",
    "'authenticated cookies' needed",
    "redirect to login page",
];

const BOT: [&str; 12] = [
    "not a bot",
    "http error 429",
    "too many requests",
    "rate-limit",
    "rate limit",
    "captcha",
    "unusual traffic",
    "anti-bot",
    "ip address is blocked",
    "ip has been blocked",
    "ip is blocked",
    "cloudflare challenge",
];

/// What yt-dlp says when it can't get at a browser's cookies.
const UNREAD: [&str; 9] = [
    "cookies database",
    "cookie database",
    "failed to decrypt",
    "cannot decrypt",
    "binarycookies",
    "failed to load cookies",
    "database is locked",
    "unable to open database file",
    "cookies.sqlite",
];

/// Whether it's in the text, and not as the end of another word: a video's
/// name for itself comes before what's wrong with it.
fn has(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| !text[..at].ends_with(|c: char| c.is_alphanumeric()))
}

fn plain(error: &str) -> String {
    error.to_lowercase().replace('\u{2019}', "'")
}

/// Which refusal an error of yt-dlp's is, if it is one.
pub fn of(error: &str) -> Option<Refused> {
    let text = plain(error);
    if unread(error) {
        None
    } else if BOT.iter().any(|p| has(&text, p)) {
        Some(Refused::Bot)
    } else {
        ACCOUNT.iter().any(|p| has(&text, p)).then_some(Refused::Account)
    }
}

/// Whether it's the browser that didn't hand over its sign-in: the site was
/// never asked.
pub fn unread(error: &str) -> bool {
    let text = plain(error);
    UNREAD.iter().any(|p| text.contains(p))
}

/// The same of a download that failed. Only what yt-dlp fetches is refused
/// like this: another server's "429" says nothing of a sign-in.
pub fn of_job(j: &Job) -> Option<Refused> {
    (j.kind == JobType::Social && j.status == JobStatus::Failed).then(|| of(&j.error_msg)).flatten()
}

/// What went wrong in a line, if it's one of those that godl has words for.
/// `link` is what was asked for, or "".
pub fn words(error: &str, link: &str) -> Option<String> {
    if unread(error) {
        let text = plain(error);
        let whose = crate::browsers::KNOWN.iter().find(|(id, _)| has(&text, id));
        return Some(match whose {
            Some((id @ "firefox", name)) => format!("godl couldn’t read {name}’s sign-in. Is {id} set up here?").replace("firefox", name),
            Some((_, name)) => format!("godl couldn’t read {name}’s sign-in. Firefox’s usually works"),
            None => "godl couldn’t read the browser’s sign-in. Firefox’s usually works".into(),
        });
    }
    Some(match of(error)? {
        Refused::Bot => format!("{} thinks this is a bot", site(error, link).unwrap_or("The site".into())),
        Refused::Account => "This video needs an account".into(),
    })
}

/// The same in full, for whoever has it open.
pub fn at_length(refused: Refused, site: &str) -> String {
    match refused {
        Refused::Bot => format!("{site} thinks this is a bot, so it won’t send the video."),
        Refused::Account => format!("This video needs an account: {site} only shows it to those who are signed in, or allowed to see it."),
    }
}

/// The site's own words, without yt-dlp's name for the video before them
/// and its advice after.
pub fn said(error: &str) -> String {
    let what = error.lines().next().unwrap_or_default();
    let what = what.split(" (auto-retry ").next().unwrap_or(what);
    let what = what.strip_prefix("yt-dlp: ").map_or(what, bare);
    let ends = [" Use --", " See  http", " See http", " Also see ", " (caused by "];
    let end = ends.iter().filter_map(|e| what.find(e)).min().unwrap_or(what.len());
    what[..end].trim().trim_end_matches('.').into()
}

/// "[youtube] a-B_1: Video unavailable" without what's before the reason.
pub fn bare(said: &str) -> &str {
    let said = said.split(" (caused by ").next().unwrap_or(said);
    let said = said.strip_prefix('[').and_then(|s| s.split_once("] ")).map_or(said, |(_, s)| s);
    said.split_once(": ").filter(|(id, _)| !id.contains(' ')).map_or(said, |(_, s)| s)
}

/// Those that aren't called what their address says with a capital, by what
/// their hosts and yt-dlp's names for them begin with.
const SITES: [(&str, &str); 14] = [
    ("youtube", "YouTube"),
    ("youtu.be", "YouTube"),
    ("twitter", "X"),
    ("x.com", "X"),
    ("tiktok", "TikTok"),
    ("soundcloud", "SoundCloud"),
    ("bilibili", "BiliBili"),
    ("dailymotion", "Dailymotion"),
    ("fb.watch", "Facebook"),
    ("instagram", "Instagram"),
    ("redd.it", "Reddit"),
    ("vk.com", "VK"),
    ("ok.ru", "OK"),
    ("bbc", "BBC"),
];

/// What a site is called: after yt-dlp's name for it at the start of the
/// error, or else where the link leads.
pub fn site(error: &str, link: &str) -> Option<String> {
    let its = error.strip_prefix("yt-dlp: ").unwrap_or(error);
    let its = its.strip_prefix('[').and_then(|s| s.split_once(']')).map(|(name, _)| name.split(':').next().unwrap_or(name));
    let its = its.filter(|n| !n.is_empty() && *n != "generic").map(str::to_lowercase);
    its.or_else(|| host(link)).map(|n| called(&n))
}

fn called(name: &str) -> String {
    if let Some((_, called)) = SITES.iter().find(|(start, _)| name.starts_with(start)) {
        return called.to_string();
    }
    // Of an address, without its end.
    let mut rest = name.split('.').next().unwrap_or(name).chars();
    rest.next().map(|first| first.to_uppercase().chain(rest).collect()).unwrap_or_default()
}

/// The site that a link leads to, the same for each of its addresses:
/// "youtube.com" for "https://music.youtube.com/…" and "https://youtu.be/…".
pub fn host(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    let host = url.domain()?.to_lowercase();
    let parts: Vec<&str> = host.split('.').collect();
    // "bbc.co.uk": the last two are no site of their own.
    let own = match parts[..] {
        [.., second, last] if last.len() == 2 && matches!(second, "co" | "com" | "net" | "org" | "ac" | "gov") => 3,
        _ => 2,
    };
    Some(match &parts[parts.len().saturating_sub(own)..].join(".")[..] {
        "youtu.be" | "youtube-nocookie.com" => "youtube.com".into(),
        "twitter.com" => "x.com".into(),
        "fb.watch" => "facebook.com".into(),
        other => other.into(),
    })
}

/// What the site at a link is called.
pub fn called_at(link: &str) -> String {
    host(link).map_or_else(|| "The site".into(), |h| called(&h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADVICE: &str = " Use --cookies-from-browser or --cookies for the authentication. See  https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp  for how to manually pass cookies.";

    #[test]
    fn tells_refusals_apart() {
        use Refused::*;
        for (error, want) in [
            ("[youtube] dQw: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies", Some(Bot)),
            ("[youtube] dQw: Sign in to confirm you're not a bot. Use --cookies-from-browser or --cookies", Some(Bot)),
            (
                "[youtube] a: Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour.",
                Some(Bot),
            ),
            ("[youtube:tab] @k: Unable to download API page: HTTP Error 429: Too Many Requests (caused by <HTTPError 429>)", Some(Bot)),
            ("[Instagram] C1: Requested content is not available, rate-limit reached or login required. Use --cookies", Some(Bot)),
            ("[TikTok] 7: Your IP address is blocked from accessing this post", Some(Bot)),
            ("[generic] Got HTTP Error 403 caused by Cloudflare anti-bot challenge; try again with  --impersonate", Some(Bot)),
            ("[youtube] a: Private video. Sign in if you've been granted access to this video. Use --cookies-from-browser", Some(Account)),
            ("[youtube] a: Join this channel to get access to members-only content like this video, and other perks.", Some(Account)),
            ("[youtube] a: This video is available to this channel’s members on level: Fan (or any higher level).", Some(Account)),
            ("[youtube] a: Sign in to confirm your age. This video may be inappropriate for some users. Use --cookies", Some(Account)),
            ("[niconico] sm9: This video is only available for registered users. Use --username and --password", Some(Account)),
            ("[vimeo] 1: This video is only available when logged-in. Use --cookies", Some(Account)),
            // Not the site's refusal, or none that a sign-in helps with.
            ("[youtube] a: Video unavailable", None),
            ("[youtube] a: The uploader has not made this video available in your country", None),
            ("[generic] a: Unable to download webpage: HTTP Error 403: Forbidden", None),
            ("[x] a: Unable to download the blog in full", None),
            ("Could not copy Chrome cookie database. See  https://github.com/yt-dlp/yt-dlp/issues/7271  for more info", None),
            ("could not find firefox cookies database in '/home/a/.mozilla/firefox'", None),
        ] {
            assert_eq!(of(error), want, "{error}");
            assert_eq!(of(&format!("yt-dlp: {error}")), want, "{error}");
        }
    }

    #[test]
    fn says_it_in_godls_words() {
        let bot = format!("yt-dlp: [youtube] a: Sign in to confirm you’re not a bot.{ADVICE}");
        for (error, link, want) in [
            (&bot[..], "", Some("YouTube thinks this is a bot")),
            ("yt-dlp: [Instagram] a: login required, rate-limit reached", "", Some("Instagram thinks this is a bot")),
            ("yt-dlp: [generic] HTTP Error 429: Too Many Requests", "https://www.films.co.uk/a", Some("Films thinks this is a bot")),
            ("HTTP Error 429: Too Many Requests", "", Some("The site thinks this is a bot")),
            ("yt-dlp: [youtube] a: Private video", "", Some("This video needs an account")),
            (
                "yt-dlp: Failed to decrypt with DPAPI. See  https://github.com/yt-dlp/yt-dlp/issues/10927",
                "",
                Some("godl couldn’t read the browser’s sign-in. Firefox’s usually works"),
            ),
            (
                "yt-dlp: Could not copy Chrome cookie database. See  https://github.com",
                "",
                Some("godl couldn’t read Chrome’s sign-in. Firefox’s usually works"),
            ),
            (
                "yt-dlp: could not find firefox cookies database in '/h'",
                "",
                Some("godl couldn’t read Firefox’s sign-in. Is Firefox set up here?"),
            ),
            ("yt-dlp: [youtube] a: Something new", "", None),
        ] {
            assert_eq!(words(error, link).as_deref(), want, "{error}");
        }
        assert_eq!(said(&bot), "Sign in to confirm you’re not a bot");
        assert_eq!(
            said("yt-dlp: [youtube] a: Private video. Sign in if you've been granted access to this video. Use --cookies"),
            "Private video. Sign in if you've been granted access to this video"
        );
        assert_eq!(
            said("yt-dlp: [youtube] a: HTTP Error 429: Too Many Requests (caused by <x>) (auto-retry 1/3 in 5s)"),
            "HTTP Error 429: Too Many Requests"
        );
    }

    #[test]
    fn one_site_whatever_its_address() {
        for l in ["https://www.youtube.com/watch?v=a", "https://youtu.be/a", "https://m.youtube.com/a", "https://music.youtube.com/a"] {
            assert_eq!((host(l).as_deref(), called_at(l).as_str()), (Some("youtube.com"), "YouTube"));
        }
        assert_eq!(host("https://www.bbc.co.uk/iplayer").as_deref(), Some("bbc.co.uk"));
        assert_eq!((host("https://twitter.com/a"), called_at("https://twitter.com/a")), (Some("x.com".into()), "X".into()));
        assert_eq!(called_at("https://player.vimeo.com/1"), "Vimeo");
        assert_eq!((host("nonsense"), host("http://127.0.0.1/a")), (None, None));
    }
}
