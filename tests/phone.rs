//! Uses godl as the iPhone app does, through what ios/godl.h names, in a
//! process of its own.
#![cfg(all(target_os = "linux", debug_assertions))]

use std::{
    ffi::{CStr, CString, c_char},
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

use godl::ios::*;
use serde_json::{Value, json};

fn taken(s: *mut c_char) -> String {
    // SAFETY: it's what one of these returned, and given back once.
    unsafe {
        let text = CStr::from_ptr(s).to_str().unwrap().to_string();
        godl_free(s);
        text
    }
}

fn address(s: *mut c_char) -> (SocketAddr, String) {
    let v: Value = serde_json::from_str(&taken(s)).unwrap();
    assert_eq!((&v["username"], &v["password"]), (&json!(""), &json!("")), "{v}");
    let (at, token) = v["address"].as_str().unwrap_or_else(|| panic!("{v}")).split_once("/?token=").unwrap();
    (at.strip_prefix("http://").unwrap().parse().unwrap(), token.into())
}

/// The web interface, as the page speaks to it.
struct Page(SocketAddr, String);

impl Page {
    fn ask(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let (Self(at, token), body) = (self, if body.is_null() { String::new() } else { body.to_string() });
        let mut c = TcpStream::connect(at).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let kind = "content-type: application/json\r\nconnection: close";
        write!(
            c,
            "{method} {path} HTTP/1.1\r\nhost: {at}\r\ncookie: godl_web={token}\r\n{kind}\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut all = String::new();
        c.read_to_string(&mut all).unwrap();
        let (head, body) = all.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(body).unwrap_or(Value::Null))
    }
}

/// Does to all that listens in this process what iOS does while it sleeps.
fn close_listeners() -> usize {
    let mut n = 0;
    for f in fs::read_dir("/proc/self/fd").unwrap().flatten() {
        let fd: i32 = f.file_name().to_str().unwrap().parse().unwrap();
        let (mut on, mut len) = (0i32, 4u32);
        // SAFETY: at worst it's no socket, which it says.
        unsafe {
            if libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ACCEPTCONN, (&raw mut on).cast(), &mut len) == 0 && on != 0 {
                assert_eq!(libc::shutdown(fd, libc::SHUT_RDWR), 0);
                n += 1;
            }
        }
    }
    n
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn as_the_iphone_app() {
    let t = tempfile::tempdir().unwrap();
    // Longer than any socket's path may be.
    let home = t.path().join("Containers-Data-Application").join("0123456789ABCDEF".repeat(12));
    let (data, documents) = (home.join("Library/Application Support/godl"), home.join("Documents"));
    let set = |k: &str, v: &Path| {
        // SAFETY: nothing else runs yet in this process that could read it.
        unsafe { std::env::set_var(k, v) }
    };
    set("GODL_AS_IPHONE", Path::new("1"));
    set("HOME", &home);
    set("TMPDIR", &home.join("tmp"));
    set("GODL_DATA_DIR", &data);
    set("GODL_DOWNLOADS_DIR", &documents);
    set("XDG_RUNTIME_DIR", &home.join("run"));
    // Nothing may be looked for, nor found.
    set("PATH", Path::new("/nonexistent"));

    // Before it runs, there's nothing to say and nothing to go wrong.
    assert_eq!((taken(godl_status()), taken(godl_ended())), (String::new(), "[]".into()));
    godl_network(false);
    godl_all(true);
    godl_look();
    godl_unshare();
    // SAFETY: null is allowed.
    unsafe {
        godl_again(std::ptr::null());
        godl_free(std::ptr::null_mut());
    }

    let (at, token) = address(godl_start());
    assert_eq!(address(godl_start()), (at, token.clone()), "it's running already");
    let page = Page(at, token);
    let (_, state) = page.ask("GET", "/api/state", Value::Null);
    assert_eq!((&state["ios"], &state["android"], &state["downloads"]), (&json!(true), &json!(false), &json!(documents)), "{state}");
    assert_eq!(serde_json::from_str::<Value>(&taken(godl_status())).unwrap()["busy"], 0);

    // What takes another program says so, and says it at once.
    let cannot = "The iPhone app can’t do this yet";
    let video = json!({ "type": "social", "links": ["https://video.example/watch"] });
    let start = Instant::now();
    let refused = |(status, v): (u16, Value)| assert!(status >= 400 && v["error"] == cannot, "{status} {v}");
    refused(page.ask("POST", "/api/preview", video.clone()));
    refused(page.ask("POST", "/api/play/open", json!({ "kind": "link", "link": "https://video.example/watch" })));
    // Feeds can be followed, and channels can't.
    let (status, v) = page.ask("POST", "/api/follows", json!({ "links": ["https://www.youtube.com/@a"] }));
    assert!(status >= 400 && v["error"].as_str().unwrap().contains("can follow podcasts"), "{status} {v}");
    refused(page.ask("POST", "/api/tv/record", json!({ "channel": 1 })));
    let (_, v) = page.ask("POST", "/api/jobs", video);
    assert!(v.to_string().contains(cannot), "{v}");
    assert!(start.elapsed() < Duration::from_secs(5));

    // A plain file is downloaded, and played as it is.
    let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let link = format!("http://{}/film.mp4", web.local_addr().unwrap());
    std::thread::spawn(move || {
        while let Ok((mut c, _)) = web.accept() {
            let _ = c.read(&mut [0; 4096]);
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nmoves");
        }
    });
    let (_, v) = page.ask("POST", "/api/jobs", json!({ "type": "url", "links": [link] }));
    let id = v["started"][0].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
    let mut ended = String::new();
    until("the download didn't end", || {
        ended = taken(godl_ended());
        ended != "[]"
    });
    let film = documents.join("film.mp4");
    let e = &serde_json::from_str::<Value>(&ended).unwrap()[0];
    assert_eq!((&e["failed"], &e["tell"], &e["main"]), (&json!(false), &json!(true), &json!(film)), "{e}");
    let (status, v) = page.ask("POST", "/api/play/open", json!({ "kind": "job", "job": id }));
    assert_eq!((status, &v["direct"], &v["path"]), (200, &json!(true), &json!(film)), "{v}");
    assert_eq!((v["audio"].as_array().map(Vec::len), v["subs"].as_array().map(Vec::len)), (Some(0), Some(0)));
    assert_eq!(page.ask("GET", &format!("/api/play/{}/file", v["id"].as_str().unwrap()), Value::Null).0, 200);
    let id = CString::new(id).unwrap();
    // SAFETY: a C string.
    unsafe { godl_again(id.as_ptr()) };

    // The app has slept.
    let (status, v) = page.ask("POST", "/api/share", json!({ "dir": documents, "host": "127.0.0.1", "port": 0, "insecure_no_auth": true }));
    assert_eq!(status, 200, "{v}");
    assert_eq!(page.ask("PUT", "/api/devices", json!({ "on": true })).0, 200);
    let feed = page.ask("GET", "/api/state", Value::Null).1;
    let share: SocketAddr = feed["share"]["urls"][0].as_str().unwrap().trim_start_matches("http://").trim_end_matches('/').parse().unwrap();
    // The server above is the fourth, and isn't godl's to open again.
    for n in [4, 3] {
        assert_eq!(close_listeners(), n, "the page, the share and the devices: what else listens?");
        assert!(TcpStream::connect(share).is_err());
        assert_eq!(address(godl_wake()).0, at, "on the same port");
        assert_eq!(page.ask("GET", "/api/state", Value::Null).0, 200);
        assert!(TcpStream::connect(share).is_ok());
    }
    godl_unshare();
    until("it's still shared", || TcpStream::connect(share).is_err());
}
