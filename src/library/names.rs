//! What a file is, going by its name and those of its folders: which film, or
//! which episode of what. People and release groups name them in many ways.

use std::sync::LazyLock;

use regex::Regex;

/// What a name says. What it doesn't is empty or 0.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Named {
    pub title: String,
    pub year: i64,
    /// 0 with an episode is a series that isn't in seasons.
    pub season: i64,
    /// More than 0 for one of a series.
    pub episode: i64,
    /// What the episode is called.
    pub own: String,
}

fn re(s: &str) -> Regex {
    Regex::new(s).expect("it's a constant")
}

macro_rules! res {
    ($($name:ident = $re:expr;)*) => { $(static $name: LazyLock<Regex> = LazyLock::new(|| re($re));)* };
}

res! {
    // S01E02, s1e2, S01.E02, S01E02-E03
    SXE = r"(?i)(?:^|[^a-z0-9])s(\d{1,2})[ ._-]*e(?:p\.?)?[ ._]*(\d{1,3})(?:[ ._-]*(?:e|-)(?:p\.?)?\d{1,3})*(?:[^0-9]|$)";
    // 1x02, but not 1920x1080
    CROSS = r"(?i)(?:^|[^a-z0-9])(\d{1,2})x(\d{2,3})(?:[^a-z0-9]|$)";
    // Season 1 Episode 2
    WORDS = r"(?i)\bseason[ ._-]*(\d{1,2})[ ._,-]*(?:episode|ep)[ ._-]*(\d{1,3})\b";
    // In a folder of its own: Season 1, S01, Series 2
    SEASON = r"(?i)^(.*?)[ ._-]*\b(?:season|series|staffel|saison|temporada)[ ._-]*(\d{1,2})\b.*$|^(.*?)[ ._-]*\bs(\d{1,2})\b(?:[^e].*)?$";
    EPISODE = r"(?i)\b(?:episode|ep|part|chapter|folge|pt)[ ._-]*(\d{1,3})\b(?:[ ._]*of[ ._]*\d+)?|(?:^|[ ._-])e(\d{1,3})\b";
    // "02 - The storm" and "02. The storm", in a folder of a season
    NUMBER = r"^\D{0,3}(\d{1,3})(?:[ ._)-]|$)";
    // "Show - 03", as anime are
    DASHED = r"^(.+?)[ ._]+-[ ._]+(\d{1,3})(?:v\d)?(?:[ ._]+[\[(-]|[ ._]*$)";
    YEAR = r"[\[( ._-]((?:19|20)\d{2})(?:[\]) ._-]|$)";
    // From here on it's about the file and not the film. With (?x) a space
    // counts only behind a backslash.
    TAGS = r"(?ix)[\[(\ ._-](?:
        \d{3,4}[pi] | [248]k | uhd | hdr(?:10)?(?:\+|plus)? | dv | sdr | dolby | 10bit | 8bit
        | x[\ .]?26[45] | h[\ .]?26[45] | hevc | avc | xvid | divx | av1 | vp9
        | web(?:[\ ._-]?(?:dl|rip))? | blu[\ ._-]?ray | b[dr]rip | brrip | bdremux | remux | dvd(?:rip|scr|r|5|9)? | hdtv(?:rip)? | pdtv | hdrip | hdcam | cam(?:rip)? | telesync
        | aac(?:\d.*)? | ac3 | e-?ac-?3 | ddp?(?:\d.*)? | dts(?:-?hd)? | truehd | atmos | flac | opus | mp3
        | proper | repack | rerip | extended | unrated | uncut | remastered | internal | limited | imax | multi | dual[\ ._-]?audio | dubbed | subbed | esubs?
        | amzn | nf | dsnp | hmax | hulu | atvp
    )(?:[\])\ ._-]|$)";
    // "[Group] Name", "www.site.example - Name"
    FRONT = r"(?i)^(?:\[[^\]]{1,40}\][ ._-]*|www\.[a-z0-9.-]+\.[a-z]{2,}[ ._-]+)+";
    // What yt-dlp puts behind a title.
    VIDEO_ID = r" \[[A-Za-z0-9_-]{6,}\]$";
    BRACKETS = r"[\[(][^\])]*[\])]";
    NOT_A_NAME = r"(?i)^(?:cd|dvd|disc|disk|video|videos|video_ts|bdmv|stream|film|films|movie|movies|series|tv|tv shows|shows|downloads?|sample|extras|subs|.*\b(?:complete|pack)\b)[ ._-]*\d*$";
}

/// Dots and underscores for spaces, and nothing around it.
fn spaced(s: &str) -> String {
    let dotted = !s.trim().contains(' ');
    let s: String = s.chars().map(|c| if c == '_' || (dotted && c == '.') { ' ' } else { c }).collect();
    // "Mr. Robot" keeps its dot, and what was "Vol..2" doesn't.
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '–' | '.' | ',' | '[' | ']' | '(' | '{' | '}' | '+' | '|')).into()
}

/// A title with its year, without what's said about the file.
fn clean(s: &str) -> (String, i64) {
    let s = FRONT.replace(s, "");
    // What's in front of the first tag. A film can be called "Web", though.
    let padded = format!("{s} ");
    let end = TAGS.find_iter(&padded).map(|m| m.start()).find(|at| *at > 0).unwrap_or(s.len());
    let s = &s[..end.min(s.len())];
    // The last year: a film can be called "1917", and "2012" is of 2009.
    let all: Vec<_> = {
        let mut from = 0;
        std::iter::from_fn(|| {
            let c = YEAR.captures_at(s, from)?;
            // Its end may be the next one's beginning.
            from = c.get(1)?.end();
            c.get(1)
        })
        .collect()
    };
    let Some(year) = all.last().filter(|y| y.start() > 1) else { return (without_brackets(s), 0) };
    let title = without_brackets(&s[..year.start() - 1]);
    if title.is_empty() { (without_brackets(s), 0) } else { (title, year.as_str().parse().unwrap_or(0)) }
}

fn without_brackets(s: &str) -> String {
    match spaced(&BRACKETS.replace_all(s, " ")) {
        t if t.is_empty() => spaced(s),
        t => t,
    }
}

/// An episode's own title, if there's anything but tags behind its number.
fn own(rest: &str) -> String {
    let rest =
        format!(" {} ", rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '.' | '_' | ':' | ']' | ')' | '[' | '(')));
    // An episode can be called "Limited time", so one tag in front isn't
    // enough, unless it's the picture's size.
    if let Some(tag) = TAGS.find(&rest).filter(|m| m.start() == 0) {
        let after = &rest[tag.end() - 1..];
        let size = tag.as_str()[1..].starts_with(|c: char| c.is_ascii_digit());
        if size || after.trim().is_empty() || TAGS.find(after).is_some_and(|m| m.start() == 0) {
            return String::new();
        }
    }
    clean(rest.trim_end()).0
}

fn num(s: &str) -> i64 {
    s.parse().unwrap_or(0)
}

/// Season and title of a folder like "Harbour Lights S02 1080p" or "Season 2".
fn of_season(folder: &str) -> Option<(String, i64)> {
    let c = SEASON.captures(folder)?;
    let (title, n) = c.get(1).zip(c.get(2)).or(c.get(3).zip(c.get(4)))?;
    Some((clean(title.as_str()).0, num(n.as_str())))
}

/// What a file is, by its name among its job's, with slashes. `job` is what
/// that is called.
pub fn read(path: &str, job: &str) -> Named {
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let file = parts.pop().unwrap_or_default();
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let stem = VIDEO_ID.replace(stem, "");
    let stem = FRONT.replace(&stem, "").into_owned();
    let folder = parts.last().copied().unwrap_or_default();
    // The nearest folder that's called like something.
    let above = || {
        let named = |f: &&&str| !NOT_A_NAME.is_match(f) && of_season(f).is_none_or(|(t, _)| !t.is_empty());
        let f = parts.iter().rev().find(named).copied().unwrap_or(job);
        match of_season(f) {
            Some((t, _)) if !t.is_empty() => (t, 0),
            _ => clean(f),
        }
    };
    let series = |title: &str, season, episode, rest: &str| {
        let (mut title, mut year) = clean(title);
        if title.is_empty() {
            (title, year) = above();
        }
        Named { title, year, season, episode, own: own(rest) }
    };
    for r in [&*SXE, &*CROSS, &*WORDS] {
        if let Some(c) = r.captures(&stem) {
            let (all, episode) = (c.get(0).unwrap(), c.get(2).unwrap());
            let rest = &stem[all.end().min(stem.len())..];
            let rest = if rest.is_empty() { &stem[episode.end()..] } else { rest };
            return series(&stem[..all.start()], num(&c[1]), num(episode.as_str()), rest);
        }
    }
    let season = of_season(folder);
    if let Some((title, season)) = season {
        let found = EPISODE.captures(&stem).and_then(|c| Some((c.get(0)?, c.get(1).or(c.get(2))?)));
        let found = found.or_else(|| NUMBER.captures(&stem).and_then(|c| Some((c.get(0)?, c.get(1)?))));
        if let Some((all, n)) = found {
            let title = if title.is_empty() { above().0 } else { title };
            return Named { title, year: 0, season, episode: num(n.as_str()), own: own(&stem[all.end()..]) };
        }
    }
    if let Some(c) = EPISODE.captures(&stem)
        && let Some(n) = c.get(1)
    {
        let all = c.get(0).unwrap();
        return series(&stem[..all.start()], 0, num(n.as_str()), &stem[all.end()..]);
    }
    if let Some(c) = DASHED.captures(&stem) {
        return series(&c[1], 0, num(&c[2]), "");
    }
    let (title, year) = clean(&stem);
    // A film's folder is often called more plainly than its file.
    if year == 0
        && !folder.is_empty()
        && let (above, y @ 1..) = clean(folder)
    {
        return Named { title: above, year: y, ..Default::default() };
    }
    Named { title: if title.is_empty() { stem } else { title }, year, ..Default::default() }
}

/// Small letters without their accents, for comparing and searching.
pub fn fold(s: &str) -> String {
    use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
    let apart = DecomposingNormalizerBorrowed::new_nfd().normalize(s);
    // The vowel signs of Indian scripts are marks too, and matter.
    let bare: String = apart.chars().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).collect();
    ComposingNormalizerBorrowed::new_nfc().normalize(&bare).to_lowercase().replace('ß', "ss").replace('’', "'")
}

/// The same with only letters and digits: what two spellings of one name have
/// in common.
pub fn key(s: &str) -> String {
    let f = fold(s).replace('&', "and");
    f.chars().filter(|c| c.is_alphanumeric() || !c.is_ascii()).filter(|c| !c.is_whitespace()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series() {
        for (path, title, season, episode, own) in [
            ("Harbour.Lights.S01E02.The.Storm.1080p.WEB-DL.x264-GRP.mkv", "Harbour Lights", 1, 2, "The Storm"),
            ("harbour lights s1e2.mkv", "harbour lights", 1, 2, ""),
            ("[Grp] Harbour_Lights_S01.E02_[720p].mkv", "Harbour Lights", 1, 2, ""),
            ("Harbour Lights - 1x02 - The storm.avi", "Harbour Lights", 1, 2, "The storm"),
            ("Harbour Lights (2019) S02E10-E11 Two parts.mkv", "Harbour Lights", 2, 10, "Two parts"),
            ("Harbour Lights/Season 1/Episode 2.mkv", "Harbour Lights", 1, 2, ""),
            ("Harbour Lights/Season 01/02 - The storm.mkv", "Harbour Lights", 1, 2, "The storm"),
            ("Harbour.Lights.S03.1080p.BluRay.x265-GRP/Harbour.Lights.S03E04.mkv", "Harbour Lights", 3, 4, ""),
            ("Harbour.Lights.S03.1080p.BluRay/04. Home.mkv", "Harbour Lights", 3, 4, "Home"),
            ("Harbour Lights/S02/E05.mkv", "Harbour Lights", 2, 5, ""),
            ("Harbour Lights Season 2 Episode 7.mp4", "Harbour Lights", 2, 7, ""),
            ("The Sea Part 3.mp4", "The Sea", 0, 3, ""),
            ("The Sea - Part 3 of 6 - Deep.mp4", "The Sea", 0, 3, "Deep"),
            ("[Subs] Kaze no Uta - 03 [1080p].mkv", "Kaze no Uta", 0, 3, ""),
            ("S01E01.mkv", "Harbour Job", 1, 1, ""),
            ("Harbour.Lights.S01E03.1080p.WEB-DL.x264-GRP.mkv", "Harbour Lights", 1, 3, ""),
            ("Harbour Lights S01E03 [1080p].mkv", "Harbour Lights", 1, 3, ""),
            ("Harbour.Lights.S01E03.HDTV.x264.mkv", "Harbour Lights", 1, 3, ""),
            ("Harbour.Lights.S01E03.Limited.Time.720p.mkv", "Harbour Lights", 1, 3, "Limited Time"),
        ] {
            let n = read(path, "Harbour Job");
            assert_eq!((n.title.as_str(), n.season, n.episode, n.own.as_str()), (title, season, episode, own), "{path}");
        }
        assert_eq!(read("Harbour Lights (2019) S02E10.mkv", "").year, 2019);
    }

    #[test]
    fn films() {
        for (path, title, year) in [
            ("The.Long.Way.2019.1080p.BluRay.x264-GRP.mkv", "The Long Way", 2019),
            ("The Long Way (2019) [1080p] [WEBRip].mp4", "The Long Way", 2019),
            ("The Long Way 720p x264.mp4", "The Long Way", 0),
            ("The.Long.Way.2019.1080p.WEB-DL/film.mkv", "The Long Way", 2019),
            ("1917.2019.2160p.UHD.mkv", "1917", 2019),
            ("2012.mkv", "2012", 0),
            ("2012 (2009).mkv", "2012", 2009),
            ("Blade Runner 2049 2017 HDR.mkv", "Blade Runner 2049", 2017),
            ("Mr. Smith Goes Home.mp4", "Mr. Smith Goes Home", 0),
            ("www.example.org - The Long Way (2019).mkv", "The Long Way", 2019),
            ("How to bake bread [dQw4w9WgXcQ].mp4", "How to bake bread", 0),
            ("clip 1920x1080.mp4", "clip 1920x1080", 0),
            ("नमस्ते दुनिया (2021).mkv", "नमस्ते दुनिया", 2021),
            ("1080p.mkv", "1080p", 0),
        ] {
            let n = read(path, "");
            assert_eq!((n.title.as_str(), n.year, n.episode), (title, year, 0), "{path}");
        }
    }

    #[test]
    fn spelled_differently() {
        assert_eq!(fold("Amélie ÉTÉ Straße"), "amelie ete strasse");
        assert_eq!(key("Tom & Jerry’s: Café"), key("tom and jerry's cafe"));
        assert_eq!(fold("हिंदी"), "हिंदी".to_string());
        assert_ne!(key("तेलुगु"), key("तेलग"), "vowel signs count");
    }
}
