use std::{collections::HashSet, time::Duration};

use axum::routing::any;
use regex::Regex;
use tokio::net::TcpListener;

use super::*;

struct Site {
    addr: std::net::SocketAddr,
    server: httpserve::Server,
}

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn site(app: Router) -> Site {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    Site { addr: l.local_addr().unwrap(), server: httpserve::Server::start(l, None, app) }
}

/// Answers everything it lets through with "ok".
async fn guarded(auth: Auth) -> Site {
    let mut open = PUBLIC_PATHS.to_vec();
    open.push(LINK_PREFIX);
    site(guard(auth, open, Router::new().fallback(any(|| async { "ok" })))).await
}

fn local() -> Auth {
    Auth::Token(TOKEN.into())
}

fn network() -> Auth {
    Auth::Password { username: "alice".into(), password: "pw".into() }
}

impl Site {
    async fn ask(&self, method: Method, path: &str, headers: &[(&str, &str)]) -> reqwest::Response {
        let c = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let mut r = c.request(method, format!("http://{}{path}", self.addr));
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        r.send().await.unwrap()
    }

    async fn status(&self, method: Method, path: &str, headers: &[(&str, &str)]) -> u16 {
        self.ask(method, path, headers).await.status().as_u16()
    }
}

/// alice:pw
const LOGIN: (&str, &str) = ("authorization", "Basic YWxpY2U6cHc=");

/// A website can have its own name lead here, but not one of Tailscale's.
#[tokio::test]
async fn takes_its_own_tailscale_name_and_no_other() {
    crate::tailscale::call_me("desk.tail1.ts.net");
    let s = guarded(network()).await;
    let get = async |host: &str| s.status(Method::GET, "/", &[("host", host), LOGIN]).await;
    assert_eq!((get("desk.tail1.ts.net:8787").await, get("Desk.tail1.ts.net").await, get("127.0.0.1:1").await), (200, 200, 200));
    for not in ["other.tail1.ts.net", "desk.tail2.ts.net", "desk.tail1.ts.net.evil.test", "evil.test", "desk", ""] {
        assert_eq!(get(not).await, 403, "{not}");
    }
    let with = |origin| [("host", "desk.tail1.ts.net:8787"), ("origin", origin), LOGIN];
    assert_eq!(s.status(Method::POST, "/", &with("http://desk.tail1.ts.net:8787")).await, 200);
    assert_eq!(s.status(Method::POST, "/", &with("http://evil.test")).await, 403);
    assert_eq!(s.status(Method::GET, "/", &[("host", "desk.tail1.ts.net")]).await, 401, "it still takes the password");
    // Opened on this computer only, there's no use for it.
    let s = guarded(local()).await;
    let cookie = format!("godl_web={TOKEN}");
    assert_eq!(s.status(Method::GET, "/", &[("host", "desk.tail1.ts.net"), ("cookie", &cookie)]).await, 403);
}

#[tokio::test]
async fn local_mode_takes_the_token_once_and_then_a_cookie() {
    let s = guarded(local()).await;
    let get = async |path: &str, h: &[(&str, &str)]| s.status(Method::GET, path, h).await;
    assert_eq!(get("/api/state", &[]).await, 401);
    assert_eq!(get("/api/state", &[("cookie", "godl_web=wrong")]).await, 401);
    assert_eq!(get("/api/state", &[("cookie", &format!("other=1; godl_web={TOKEN}"))]).await, 200);
    assert_eq!(get("/?token=nope", &[]).await, 401);
    assert_eq!(s.status(Method::POST, &format!("/?token={TOKEN}"), &[]).await, 401);

    let r = s.ask(Method::GET, &format!("/?token={TOKEN}"), &[]).await;
    assert_eq!((r.status().as_u16(), r.headers()["location"].as_bytes()), (303, &b"/"[..]));
    // Kept past the browser's exit: an installed godl starts without the
    // token.
    let cookie = r.headers()["set-cookie"].to_str().unwrap();
    assert_eq!(cookie, format!("godl_web={TOKEN}; Path=/; Max-Age=2592000; HttpOnly; SameSite=Strict"));
    let r = s.ask(Method::GET, &format!("//evil.example/?token={TOKEN}"), &[]).await;
    assert_eq!(r.headers()["location"], "/evil.example/");
}

#[tokio::test]
async fn network_mode_takes_a_password() {
    let s = guarded(network()).await;
    let r = s.ask(Method::GET, "/", &[]).await;
    assert_eq!((r.status().as_u16(), r.headers()["www-authenticate"].as_bytes()), (401, &b"Basic realm=\"godl\""[..]));
    // An extension isn't asked for it, but gets in no more than others do.
    let button = [("origin", "chrome-extension://abcdefghijklmnop")];
    let r = s.ask(Method::POST, "/button/state", &button).await;
    assert_eq!((r.status().as_u16(), r.headers().get("www-authenticate")), (401, None));
    assert_eq!(s.status(Method::POST, "/api/state", &button).await, 403);
    // alice:nope
    assert_eq!(s.status(Method::GET, "/", &[("authorization", "Basic YWxpY2U6bm9wZQ==")]).await, 401);
    assert_eq!(s.status(Method::GET, "/", &[("cookie", "godl_web=")]).await, 401);
    let r = s.ask(Method::GET, "/", &[LOGIN]).await;
    assert_eq!(r.status(), 200);
    assert!(r.headers()["content-security-policy"].to_str().unwrap().starts_with("default-src 'self'"));
    assert_eq!(r.headers()["referrer-policy"], "no-referrer");
    assert_eq!(r.headers()["x-content-type-options"], "nosniff");
}

#[tokio::test]
async fn other_websites_are_refused() {
    let s = guarded(network()).await;
    for (host, want) in [
        ("evil.example:8787", 403),
        ("evil.example", 403),
        ("127.0.0.1.evil.example", 403),
        ("localhost:8787", 200),
        ("192.168.1.5:8787", 200),
        ("192.168.1.5", 200),
        ("[::1]:8787", 200),
    ] {
        assert_eq!(s.status(Method::GET, "/", &[LOGIN, ("host", host)]).await, want, "{host}");
    }
    assert_eq!(s.status(Method::GET, "/s/x/y", &[("host", "evil.example")]).await, 403, "links too");
    let post = async |origin: &str| s.status(Method::POST, "/api/jobs", &[LOGIN, ("origin", origin)]).await;
    assert_eq!(post("http://evil.example").await, 403);
    assert_eq!(post("null").await, 403);
    assert_eq!(post(&format!("http://{}", s.addr)).await, 200);
    assert_eq!(s.status(Method::POST, "/api/jobs", &[LOGIN]).await, 200, "curl sends none");
}

#[tokio::test]
async fn only_what_installing_needs_is_open() {
    for auth in [local(), network()] {
        let s = guarded(auth).await;
        for p in ["/manifest.webmanifest", "/icon-192.png", "/favicon.ico", "/s/token/film.mkv"] {
            assert_eq!(s.status(Method::GET, p, &[]).await, 200, "{p}");
        }
        for p in ["/", "/index.html", "/app.js", "/api/state", "/godl.crt"] {
            assert_eq!(s.status(Method::GET, p, &[]).await, 401, "{p}");
        }
    }
}

#[test]
fn the_token_is_kept_and_private() {
    let d = tempfile::tempdir().unwrap();
    let tok = token(d.path()).unwrap();
    assert!(tok.len() >= 32);
    assert_eq!(token(d.path()).unwrap(), tok);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(d.path().join("webui.token")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    std::fs::write(d.path().join("webui.token"), "short\n").unwrap();
    assert_ne!(token(d.path()).unwrap(), "short");
}

fn asset(name: &str) -> &'static str {
    let (.., data) = STATIC.iter().find(|(n, ..)| *n == name).unwrap();
    std::str::from_utf8(data).unwrap()
}

#[tokio::test]
async fn serves_the_page() {
    let s = site(Router::new().fallback(static_files)).await;
    for (path, kind) in [("/", "text/html"), ("/app.js", "text/javascript"), ("/manifest.webmanifest", "application/manifest+json")] {
        let r = s.ask(Method::GET, path, &[]).await;
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with(kind), "{path}");
        assert_eq!((r.status().as_u16(), r.headers()["cache-control"].as_bytes()), (200, &b"no-cache"[..]));
    }
    assert_eq!(s.status(Method::GET, "/nope", &[]).await, 404);
}

/// A listener is handed the event. A function that takes something else, such
/// as `goUp(to)`, would go to "[object PointerEvent]", so it has to be called
/// from one: `() => goUp()`.
#[test]
fn listeners_take_no_event_for_something_else() {
    // These look at what they're given.
    let fine = ["openFind"];
    let taken = Regex::new(r"(?m)^(?:async )?function (\w+)\(([^)]+)\)|^const (\w+) = (?:async )?\(([^)]+)\) =>").unwrap();
    let handed = Regex::new(r"addEventListener\('[\w-]+', (\w+)[,)]|\bon[a-z]+: (\w+)\s*[,}]|\.on[a-z]+ = (\w+);").unwrap();
    let scripts = || STATIC.iter().filter(|(n, ..)| n.ends_with(".js")).map(|(n, ..)| (*n, asset(n)));
    let mut takes = HashSet::new();
    for (_, text) in scripts() {
        for c in taken.captures_iter(text) {
            let (name, with) = (c.get(1).or(c.get(3)).unwrap().as_str(), c.get(2).or(c.get(4)).unwrap().as_str());
            if !["e", "ev", "event"].contains(&with.trim()) && !fine.contains(&name) {
                takes.insert(name);
            }
        }
    }
    assert!(takes.contains("goUp"));
    let mut wrong = vec![];
    for (file, text) in scripts() {
        for c in handed.captures_iter(text) {
            let name = c.iter().skip(1).flatten().next().unwrap().as_str();
            if takes.contains(name) {
                wrong.push(format!("{file}: {}", &c[0]));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Only the script of the worker that decodes films may run WebAssembly.
#[tokio::test]
async fn the_decoder_has_a_policy_of_its_own() {
    use std::io::Read;

    let s = site(guard(network(), vec![], Router::new().fallback(static_files))).await;
    let policy = |r: &reqwest::Response| r.headers()["content-security-policy"].to_str().unwrap().to_string();
    for path in ["/", "/app.js", "/soft.js", "/libav/1/nope"] {
        let r = s.ask(Method::GET, path, &[LOGIN]).await;
        assert!(policy(&r).starts_with("default-src 'self'; media-src") && !policy(&r).contains("eval"), "{path}");
    }
    assert!(DECODER.len() == 2);
    for (name, kind, data) in DECODER {
        assert_eq!(s.status(Method::GET, &format!("/{name}"), &[]).await, 401, "{name}");
        let r = s.ask(Method::GET, &format!("/{name}"), &[LOGIN]).await;
        assert_eq!((r.headers()["content-type"].to_str().unwrap(), r.headers()["content-encoding"].as_bytes()), (*kind, &b"gzip"[..]));
        assert_eq!(policy(&r), "default-src 'none'; script-src 'wasm-unsafe-eval'; connect-src 'self'");
        let mut whole = vec![];
        flate2::read::GzDecoder::new(*data).read_to_end(&mut whole).unwrap();
        // Whoever wants its licences finds them where the page says.
        assert!(if name.ends_with("mjs") { whole.starts_with(b"/*!\n * libav.js") } else { whole.starts_with(b"\0asm") }, "{name}");
    }
    assert!(all_of("soft.js").contains(&format!("'{}'", DECODER[0].0)));
    assert!(all_of("licenses.txt").contains(DECODER[0].0));
}

/// Everything in the folder is compiled in, and what a browser needs to
/// install the page is open to it.
#[test]
fn no_file_is_forgotten() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/webui/static");
    let on_disk: HashSet<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(on_disk, STATIC.iter().map(|(n, ..)| n.to_string()).collect());
    let install = |n: &&String| *n == "manifest.webmanifest" || *n == "favicon.ico" || n.starts_with("icon-");
    let needed: HashSet<_> = on_disk.iter().filter(install).map(|n| format!("/{n}")).collect();
    assert_eq!(needed, PUBLIC_PATHS.iter().map(|p| p.to_string()).collect());
}

/// The page loads nothing from elsewhere and has nothing inline: its own
/// policy would block both without a word.
#[test]
fn the_page_is_self_contained() {
    for bad in [
        r#"<script[^>]+src="(https?:)?//"#,
        r#"<link[^>]+href="(https?:)?//"#,
        "@import",
        r#"url\(\s*["']?(https?:)?//"#,
        r#"fetch\(\s*["'](https?:)?//"#,
        "<script>",
        "<style",
        r#" style=""#,
        r#" on[a-z]+=""#,
    ] {
        for name in ["index.html", ".css", ".js", "manifest.webmanifest"] {
            let text = all_of(name);
            let found = Regex::new(bad).unwrap().find(&text).map(|m| m.as_str());
            assert_eq!(found, None, "{name}");
        }
    }
}

#[test]
fn the_page_works_in_old_browsers() {
    crate::testutil::works_in_old_browsers(&all_of(".css"), &all_of(".js"));
}

#[test]
fn every_id_the_script_uses_is_in_the_page() {
    let all = |re: &str, text: &str| -> HashSet<String> { Regex::new(re).unwrap().captures_iter(text).map(|c| c[1].to_string()).collect() };
    let (used, there) = (all(r"\$\('([\w-]+)'\)", &all_of(".js")), all(r#"id="([^"]+)""#, asset("index.html")));
    assert!(used.len() > 50);
    let missing: Vec<_> = used.difference(&there).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// The page asks the Android app by going to addresses only that knows, and
/// is answered by calls of its own functions. A slip in either is silent.
#[test]
fn the_android_app_and_the_page_know_each_other() {
    let app = include_str!("../../android/java/io/github/haritejakoduri/godl/MainActivity.java");
    let all = |re: &str, text: &str| -> HashSet<String> { Regex::new(re).unwrap().captures_iter(text).map(|c| c[1].to_string()).collect() };
    let page = all_of(".js");
    let (asked, known) = (all(r"'(godl-[a-z]+):", &page), all(r#"case "(godl-[a-z]+)":"#, app));
    assert!(asked.contains("godl-folders") && asked.is_subset(&known), "{asked:?} {known:?}");
    let (called, there) = (all(r"\b(godl[A-Z]\w+)", app), all(r"window\.(godl[A-Z]\w+) = ", &page));
    assert!(called.contains("godlFolders") && called.is_subset(&there), "{called:?} {there:?}");
}

/// Without any one of these a browser just never offers to install it.
#[test]
fn the_page_can_be_installed() {
    let m: serde_json::Value = serde_json::from_str(asset("manifest.webmanifest")).unwrap();
    assert_eq!(m["display"], "standalone");
    assert!(!m["start_url"].as_str().unwrap().is_empty());
    let icons = m["icons"].as_array().unwrap();
    assert!(icons.iter().all(|i| STATIC.iter().any(|(n, ..)| i["src"] == *n)));
    let maskable = icons.iter().filter(|i| i["purpose"] == "maskable").count();
    assert!(maskable > 0 && maskable < icons.len());
    for want in [
        r#"rel="manifest""#,
        r#"rel="icon""#,
        r#"rel="apple-touch-icon""#,
        r#"name="theme-color""#,
        r#"name="apple-mobile-web-app-capable" content="yes""#,
        r#"name="apple-mobile-web-app-title""#,
        r#"name="apple-mobile-web-app-status-bar-style""#,
    ] {
        assert!(asset("index.html").contains(want), "{want}");
    }
}

#[tokio::test]
async fn bad_input_is_told_as_json() {
    let app = Router::new().route("/", axum::routing::post(async |Input(n): Input<u32>| json(n)));
    let s = site(app).await;
    let post = async |body: Vec<u8>| {
        let r = reqwest::Client::new().post(format!("http://{}/", s.addr)).body(body).send().await.unwrap();
        (r.status().as_u16(), r.text().await.unwrap())
    };
    assert_eq!(post(b"5".into()).await, (200, "5".into()));
    let (status, why) = post(b"x".into()).await;
    assert!(status == 400 && why.starts_with(r#"{"error":"bad request: "#), "{why}");
    assert_eq!(post(vec![b' '; MAX_BODY + 1]).await.0, 400);
}

/// Closing frees the port at once but lets the request that asked for it
/// finish, and cuts off a feed that never would.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_server() {
    let slow = async || {
        tokio::time::sleep(Duration::from_millis(100)).await;
        "done"
    };
    let feed = Broadcaster::new(Duration::from_secs(60), || "x".into());
    let app = Router::new().route("/slow", any(slow)).route("/feed", any(async move || feed.subscribe().into_response()));
    let s = site(app).await;
    let url = |p: &str| format!("http://{}{p}", s.addr);
    let waiting = tokio::spawn(reqwest::get(url("/slow")));
    let mut feed = reqwest::get(url("/feed")).await.unwrap();
    assert_eq!(feed.headers()["content-type"], "text/event-stream");
    assert_eq!(feed.chunk().await.unwrap().unwrap(), "data: x\n\n");
    tokio::time::sleep(Duration::from_millis(30)).await;
    s.server.close(Duration::from_millis(300)).await;
    TcpListener::bind(s.addr).await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap().text().await.unwrap(), "done");
    let ended = tokio::time::timeout(Duration::from_secs(5), feed.chunk()).await.unwrap();
    assert!(!matches!(ended, Ok(Some(_))));
}

/// The page's scripts share one scope: of two functions of one name the later
/// one answers for both, and a const of that name stops its script altogether.
#[test]
fn no_two_scripts_have_a_name_in_common() {
    let page = asset("index.html");
    let scripts = Regex::new(r#"script src="([^"]+)""#).unwrap();
    let functions = Regex::new(r"(?m)^(?:async )?(?:function\*? ?|class )([\w$]+)").unwrap();
    let values = Regex::new(r"(?m)^(?:const|let) (.*)$").unwrap();
    // The names of "let a = 1, b;" and "const { a, b } = c;".
    let named = Regex::new(r"(?:^|, )[\[{]? ?([A-Za-z_$][\w$]*)").unwrap();
    let mut seen: std::collections::HashMap<String, String> = Default::default();
    for script in scripts.captures_iter(page).map(|c| c[1].to_string()) {
        let text = asset(&script);
        // One in a block of its own keeps them to itself.
        if text.contains("\n{\n") && text.ends_with("\n}\n") {
            continue;
        }
        let mut names: HashSet<String> = functions.captures_iter(text).map(|c| c[1].into()).collect();
        for line in values.captures_iter(text) {
            let first = named.captures(&line[1]).map(|c| c[1].to_string());
            names.extend(first);
            // Past a call, a list or a function it's no longer names.
            let plain = line[1].split(['(', '[', '{', '\'', '`']).next().unwrap_or_default().to_string();
            names.extend(named.captures_iter(&plain).map(|c| c[1].to_string()));
        }
        assert!(!names.is_empty(), "{script}");
        for name in names {
            if let Some(other) = seen.insert(name.clone(), script.clone()) {
                panic!("{name} is in both {other} and {script}");
            }
        }
    }
}
