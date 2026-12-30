use clap::error::ErrorKind;
use regex::Regex;

use super::*;
use crate::store::Settings;

fn parse(line: &str) -> Result<Cli, clap::Error> {
    let m = command().try_get_matches_from(shell_words(line))?;
    Cli::from_arg_matches(&m)
}

/// Splits on spaces outside "double quotes", all the quoting the guide
/// uses.
fn shell_words(line: &str) -> Vec<String> {
    let (mut words, mut cur, mut quoted, mut any) = (vec![], String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            ' ' if !quoted => {
                if std::mem::take(&mut any) {
                    words.push(std::mem::take(&mut cur));
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    words.extend(any.then_some(cur));
    words
}

#[test]
fn the_command_tree_is_sound() {
    command().debug_assert();
}

/// Every command the guide tells a reader to type has to be one.
#[test]
fn the_guides_commands_exist() {
    let page = crate::guide::HTML.as_str();
    let re = |r: &str| Regex::new(r).unwrap();
    let text = |s: &str| {
        let s = re("<[^>]+>").replace_all(s, "").into_owned();
        s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
    };
    let comment = re(r#"(?s)<span class="c">.*?</span>"#);
    let mut lines: Vec<String> = vec![];
    for block in re(r#"(?s)<div class="term"><pre>(.*?)</pre>"#).captures_iter(page) {
        let block = text(&comment.replace_all(&block[1], ""));
        lines.extend(block.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()));
    }
    assert!(lines.len() >= 30, "found only {} lines; did the guide's markup change?", lines.len());
    // Prose may name a command without what it needs.
    lines.extend(re("<code>(godl [^<]*)</code>").captures_iter(page).map(|c| text(&c[1])));
    for line in &lines {
        assert!(line.starts_with("godl"), "{line:?}");
        if let Err(e) = parse(line) {
            use ErrorKind::*;
            assert!(
                matches!(e.kind(), DisplayHelp | DisplayVersion | MissingRequiredArgument | DisplayHelpOnMissingArgumentOrSubcommand),
                "the guide says {line:?}, but: {e}"
            );
        }
    }
}

/// The guide works offline, so it can't load anything.
#[test]
fn the_guide_is_self_contained() {
    for r in ["<script[^>]+src=", "<link[^>]+href=", r#"<img[^>]+src="http"#, "@import", r#"url\(\s*["']?http"#] {
        assert!(!Regex::new(r).unwrap().is_match(&crate::guide::HTML), "{r}");
    }
}

/// What the guide has in bold is on the web page, letter for letter.
#[test]
fn the_guides_words_are_on_the_page() {
    let word = Regex::new("<b>([^<]+)</b>").unwrap();
    let page = crate::webui::all_of("index.html") + &crate::webui::all_of(".js");
    let words: Vec<_> = word.captures_iter(&crate::guide::HTML).map(|c| c[1].to_string()).collect();
    assert!(words.len() > 50, "{words:?}");
    for w in words {
        assert!([format!(">{w}<"), format!("'{w}'"), format!("\"{w}\"")].iter().any(|w| page.contains(w)), "the page doesn't say {w:?}");
    }
}

#[test]
fn the_guide_works_in_old_browsers() {
    let part = |tag: &str| {
        let re = Regex::new(&format!("(?s)<{tag}>(.*?)</{tag}>")).unwrap();
        re.captures_iter(&crate::guide::HTML).map(|c| c[1].to_string()).collect::<String>()
    };
    crate::testutil::works_in_old_browsers(&part("style"), &part("script"));
}

/// Its contents lead to every part, and nothing leads nowhere.
#[test]
fn the_guides_contents_are_complete() {
    let all = |re: &str| Regex::new(re).unwrap().captures_iter(&crate::guide::HTML).map(|c| c[1].to_string()).collect::<Vec<_>>();
    assert_eq!(all("<li><a href=\"#([a-z]+)\">"), all("<section class=\"gl sheet\" id=\"([a-z]+)\">"));
    let ids = all(" id=\"([^\"]+)\"");
    for to in all("href=\"#([^\"]+)\"") {
        assert!(ids.contains(&to), "{to}");
    }
}

#[tokio::test]
async fn serves_the_guide() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, guide::router()).await });
    let r = reqwest::get(format!("{url}/")).await.unwrap();
    assert_eq!((r.status().as_u16(), &r.headers()["content-type"]), (200, &"text/html; charset=utf-8".parse().unwrap()));
    assert!(r.headers()["content-security-policy"].to_str().unwrap().starts_with("default-src 'none'; "));
    assert_eq!(r.text().await.unwrap(), *crate::guide::HTML);
    assert_eq!(reqwest::get(format!("{url}/else")).await.unwrap().status(), 404);
}

#[test]
fn flags_parse_as_they_always_have() {
    // A value may look like a flag, and the last of two counts.
    let Command::Connection { action: connection::Action::Add(_) } =
        parse("godl conn add nas --password -secret --url http://a --url http://b").unwrap().command.unwrap()
    else {
        panic!()
    };
    let Command::Url(u) = parse("godl url x -c 2 -c 3 -H A:1 -H B:2 --user-agent me --cookie \"a=b\"").unwrap().command.unwrap() else {
        panic!()
    };
    assert_eq!(u.request.options().unwrap().headers, ["A:1", "B:2", "User-Agent: me", "Cookie: a=b"]);
    for ok in [
        "godl rm 1 -p",
        "godl retry 1",
        "godl retry --refused",
        "godl connections rm x",
        "godl tray --attached",
        "godl __daemon",
        "godl",
        "godl web --port 9000",
        "godl rename 1 \"New name\"",
        "godl next 1",
        "godl new-link 1 https://a.example/b",
        "godl trust 1",
        "godl show 1",
        "godl when-done sleep",
        "godl open magnet:?xt=urn:btih:x",
        "godl url https://a.example/[1-2] --as-is",
    ] {
        assert!(parse(ok).is_ok(), "{ok}");
    }
    for bad in [
        "godl bogus",
        "godl list x",
        "godl list --foo",
        "godl url x -c y",
        "godl pause",
        "godl pause x --all",
        "godl retry --all",
        "godl retry",
        "godl retry x --refused",
        "godl serve . -p 70000",
        "godl rename 1",
        "godl when-done explode",
    ] {
        assert!(!matches!(parse(bad).err().unwrap().kind(), ErrorKind::DisplayHelp), "{bad}");
    }
    assert_eq!(parse("godl -v").err().unwrap().to_string(), format!("godl version {VERSION}\n"));
    assert_eq!(parse("godl url -h").err().unwrap().to_string(), parse("godl url --help").err().unwrap().to_string());
}

#[test]
fn a_bad_header_or_cookie_file_fails_at_once() {
    for line in ["godl url x -H nocolon", "godl url x --cookies /nonexistent"] {
        let Command::Url(u) = parse(line).unwrap().command.unwrap() else { panic!() };
        assert!(u.request.options().is_err(), "{line}");
    }
}

#[test]
fn picks_a_format() {
    let get = |line: &str| match parse(line).unwrap().command.unwrap() {
        Command::Play(p) => p.format.selector(),
        _ => panic!(),
    };
    assert_eq!(get("godl play x").unwrap(), "");
    assert_eq!(get("godl play x -f best").unwrap(), "best");
    assert_eq!(get("godl play x -p 720p").unwrap(), social::lookup("720p").unwrap().format);
    assert!(get("godl play x -p 720p -f best").unwrap_err().to_string().contains("not both"));
    assert!(get("godl play x -p 1p").unwrap_err().to_string().contains("--list-presets"));
}

#[test]
fn reads_a_links_file() {
    let got = add::read_links("  https://a.example/1  \n\n# a comment\nhttps://b.example/2\r\n".as_bytes()).unwrap();
    assert_eq!(got, ["https://a.example/1", "https://b.example/2"]);
}

#[test]
fn digests_and_durations() {
    assert!(add::is_sha256(&"aF0".repeat(22)[..64]));
    assert!(!add::is_sha256(&"a".repeat(63)) && !add::is_sha256(&"g".repeat(64)));
    let d = |s| add::parse_duration(s).map(|d| d.as_millis());
    assert_eq!(d("1h30m").unwrap(), 5_400_000);
    assert_eq!((d("1.5h").unwrap(), d("90s").unwrap(), d("250ms").unwrap(), d("0").unwrap()), (5_400_000, 90_000, 250, 0));
    for bad in ["", "5", "m", "1d", "1.2.3s", "-5m", "h5"] {
        assert!(d(bad).is_err(), "{bad}");
    }
}

#[test]
fn job_cells() {
    use crate::store::JobStatus::*;
    assert_eq!(jobs::status_cell(Failed, "no space"), "failed: no space");
    let bot = "yt-dlp: [youtube] a: Sign in to confirm you’re not a bot. Use --cookies";
    assert_eq!(jobs::status_cell(Failed, bot), "failed: YouTube thinks this is a bot");
    assert_eq!((jobs::status_cell(Failed, ""), jobs::status_cell(Paused, "old")), ("failed".into(), "paused".into()));
}

fn share(host: &str, tls: bool, user: &str) -> crate::fileserver::Share {
    crate::fileserver::Share {
        place: crate::fileserver::Place::new("/srv".into(), Default::default()),
        host: host.into(),
        port: 81,
        tls,
        username: user.into(),
        password: String::new(),
        key: "0123".into(),
        write: Default::default(),
        _server: None,
    }
}

#[test]
fn serve_banner() {
    let ips = ["192.168.1.42".to_string()];
    let b = serve::banner(&share("0.0.0.0", true, "alice"), true, &ips);
    // 0.0.0.0 isn't something another device can connect to.
    assert!(!b.contains("0.0.0.0:"), "{b}");
    assert!(b.find("https://127.0.0.1:81/ ").unwrap() < b.find("https://192.168.1.42:81/ ").unwrap());
    assert!(b.contains("add <name> --url https://192.168.1.42:81/dav/ --username alice\n") && b.contains("Self-signed"), "{b}");
    assert!(serve::banner(&share("0.0.0.0", false, ""), false, &[]).contains("--url http://127.0.0.1:81/dav/\n"));
    let b = serve::banner(&share("::1", false, ""), false, &ips);
    assert!(b.contains("  Browse:  http://[::1]:81/\n") && b.contains("No password") && !b.contains("192.168"), "{b}");
}

#[test]
fn web_settings() {
    let never = || -> Result<String> { panic!("asked for a password") };
    let web = |line: &str| match parse(line).unwrap().command.unwrap() {
        Command::Web(w) => w,
        _ => panic!(),
    };
    let on = web("godl web").apply(Settings::default(), never).unwrap();
    assert_eq!(on, Settings { webui: true, ..Settings::default() });
    assert!(web("godl web --network").apply(on.clone(), never).unwrap_err().to_string().contains("--username"));
    assert!(web("godl web --https").apply(on.clone(), never).unwrap_err().to_string().contains("--network only"));
    let net = web("godl web --network --https --username a --port 9").apply(on, || Ok("p".into())).unwrap();
    assert!(net.webui_network && net.webui_https && net.webui_password == "p" && net.webui_port == 9);
    // What was set before stays set.
    assert_eq!(web("godl web").apply(net.clone(), never).unwrap(), net);
    assert!(!web("godl web --local").apply(net.clone(), never).unwrap().webui_network);
    assert!(!web("godl web --no-https").apply(net.clone(), never).unwrap().webui_https);
    assert_eq!(web("godl web --off").apply(net.clone(), never).unwrap(), Settings { webui: false, ..net.clone() });

    let (url, text) = web::network_banner(&net, 9, &["10.0.0.2".into()]);
    assert_eq!(url, "https://127.0.0.1:9/");
    assert!(text.contains("  https://10.0.0.2:9/godl.crt\n"), "{text}");
}

#[test]
fn update_results() {
    use crate::selfupdate::Outcome::*;
    let r = |o| update::own_result(Ok((o, "9.9.9".into())));
    assert_eq!((r(Updated).as_str(), r(AlreadyLatest).as_str()), ("", "already up to date."));
    assert!(r(Managed).contains("apt upgrade") && r(Unsupported).starts_with("9.9.9 available"));
}

/// Front ends may use the rest of godl but not the reverse, and only the
/// command line starts the dashboard.
#[test]
fn front_ends_stay_on_top() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![src.clone()];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(&src).unwrap();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") && !rel.starts_with("cmd") && rel != std::path::Path::new("main.rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                assert!(!text.contains("crate::cmd"), "{} uses crate::cmd", rel.display());
                assert!(!text.contains("crate::tui") || rel.starts_with("tui"), "{} uses crate::tui", rel.display());
            }
        }
    }
}
