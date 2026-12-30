//! Runs the built godl against a daemon of its own.
#![cfg(unix)]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

struct Rig {
    dir: tempfile::TempDir,
}

struct Ran {
    ok: bool,
    out: String,
    err: String,
}

impl Rig {
    fn new() -> Self {
        // Without links, as godl prints paths: a Mac's /var is one.
        Self { dir: tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_godl"));
        c.args(args).stdin(Stdio::null()).current_dir(self.dir.path());
        // No player, browser or yt-dlp of the machine's, and no proxy.
        c.env_clear().env("PATH", "/nonexistent").env("GODL_NO_TRAY", "1").env("HOME", self.dir.path());
        c.env("GODL_SOCKET_PATH", self.path("sock"));
        for (k, d) in [("XDG_CONFIG_HOME", "config"), ("XDG_RUNTIME_DIR", "run"), ("XDG_CACHE_HOME", "cache")] {
            c.env(k, self.path(d));
        }
        c
    }

    fn run(&self, args: &[&str]) -> Ran {
        ran(self.cmd(args).output().unwrap())
    }

    /// Its output, for a command that has to work.
    fn ok(&self, args: &[&str]) -> String {
        let r = self.run(args);
        assert!(r.ok, "godl {args:?}: {}{}\n{}", r.out, r.err, self.log());
        r.out
    }

    /// Its error, for one that has to fail.
    fn fails(&self, args: &[&str]) -> String {
        let r = self.run(args);
        assert!(!r.ok && r.err.starts_with("godl: "), "godl {args:?}: {:?} {:?}", r.out, r.err);
        r.err
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path(".local/share/godl/daemon.log")).unwrap_or_default()
    }

    /// The list, once it says `what`.
    fn wait(&self, what: &str) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let list = self.ok(&["list"]);
            if list.contains(what) {
                return list;
            }
            assert!(Instant::now() < end, "no {what:?} in:\n{list}\n{}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The daemon's answer to a request in its own protocol.
    fn ask(&self, request: &str) -> String {
        let mut s = UnixStream::connect(self.path("sock")).unwrap();
        writeln!(s, "{request}").unwrap();
        let mut answer = String::new();
        BufReader::new(s).read_line(&mut answer).unwrap();
        answer
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The daemon outlives the commands that start it.
        if let Ok(mut s) = UnixStream::connect(self.path("sock")) {
            let _ = s.write_all(b"{\"cmd\":\"shutdown\"}\n");
            let _ = s.read_to_end(&mut vec![]);
        }
    }
}

fn ran(o: Output) -> Ran {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    Ran { ok: o.status.success(), out: text(o.stdout), err: text(o.stderr) }
}

/// Serves `data` at every path, with ranges, and returns the base URL.
fn serve(data: Vec<u8>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let data = Arc::new(data);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let data = data.clone();
            std::thread::spawn(move || answer(s.unwrap(), &data));
        }
    });
    url
}

fn answer(mut s: TcpStream, data: &[u8]) -> Option<()> {
    let mut r = BufReader::new(s.try_clone().ok()?);
    let (mut head, mut range) = (false, None);
    for (i, line) in r.by_ref().lines().map_while(Result::ok).enumerate() {
        if i == 0 {
            head = line.starts_with("HEAD");
        }
        if let Some(v) = line.to_lowercase().strip_prefix("range: bytes=") {
            let (a, b) = v.split_once('-')?;
            range = Some((a.parse().ok()?, b.parse().unwrap_or(data.len() - 1)));
        }
        if line.is_empty() {
            break;
        }
    }
    let (a, b): (usize, usize) = range.unwrap_or((0, data.len() - 1));
    let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
    let total = data.len();
    let len = b + 1 - a;
    write!(s, "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\n").ok()?;
    write!(s, "Content-Range: bytes {a}-{b}/{total}\r\nConnection: close\r\n\r\n").ok()?;
    if !head {
        s.write_all(&data[a..=b]).ok()?;
    }
    Some(())
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * i / 7) as u8).collect()
}

fn job_id(started: &str) -> String {
    started.strip_prefix("Started job ").unwrap().split(' ').next().unwrap().into()
}

#[test]
fn a_download_from_start_to_removal() {
    let rig = Rig::new();
    let content = data(300_000);
    let url = serve(content.clone());
    assert!(rig.ok(&["list"]).starts_with("No jobs yet."));

    let out = rig.path("file.bin");
    let started = rig.ok(&["url", &format!("{url}/file.bin"), "-o", "file.bin"]);
    let id = job_id(&started);
    assert_eq!(started, format!("Started job {id} -> {}\nTrack it with \"godl status\" or \"godl list\".\n", out.display()));
    let list = rig.wait("completed");
    assert_eq!(
        list.lines().next().unwrap().split_whitespace().collect::<Vec<_>>(),
        ["ID", "TYPE", "STATUS", "PROGRESS", "SPEED", "SOURCE"]
    );
    assert!(list.contains("100% (293 KiB/293 KiB)"), "{list}");
    assert_eq!(fs::read(&out).unwrap(), content);

    // Without --purge the file stays.
    assert_eq!(rig.ok(&["rm", &id]), format!("Removed {id} from the list (files kept)\n"));
    assert!(out.exists());
    assert!(rig.fails(&["pause", &id]).contains("not found"));
}

#[test]
fn pause_restart_resume_purge() {
    let rig = Rig::new();
    let content = data(3_000_000);
    let url = serve(content.clone());
    let id = job_id(&rig.ok(&["url", &format!("{url}/slow.bin"), "-o", "slow.bin", "-R", "500K"]));
    rig.wait("active");
    let paused = rig.ok(&["pause", &id]);
    assert!(paused.starts_with(&format!("{id} paused (paused, ")), "{paused}");
    rig.wait("paused");
    assert!(rig.ok(&["resume", "--all"]).starts_with("1 on the way"));
    rig.wait("active");
    assert_eq!(rig.ok(&["pause", "--all"]), "Everything is paused\n");
    rig.wait("paused");

    assert!(rig.ok(&["restart"]).starts_with("godl's background daemon restarted (version "));
    rig.wait("paused");
    assert!(rig.ok(&["resume", &id]).starts_with(&format!("{id} resumed (")));
    rig.wait("completed");
    assert_eq!(fs::read(rig.path("slow.bin")).unwrap(), content);

    assert_eq!(rig.ok(&["remove", "--purge", &id]), format!("Removed {id}; what it downloaded is in the Trash\n"));
    assert!(!rig.path("slow.bin").exists());
    assert!(rig.ok(&["list"]).starts_with("No jobs yet."));
}

/// Puts a script in the place of yt-dlp and what goes with it. They count
/// as only just checked, so godl doesn't fetch any.
fn stand_in(rig: &Rig, script: &str) {
    let bin = rig.path(".local/share/godl/bin");
    fs::create_dir_all(&bin).unwrap();
    for name in ["yt-dlp", "ffmpeg", "deno"] {
        fs::write(bin.join(name), script).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(bin.join(format!("{name}.checked")), "").unwrap();
    }
}

fn names(dir: PathBuf) -> Vec<String> {
    fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
}

/// Stands in for yt-dlp recording a live stream, which that leaves to a
/// program of its own.
const RECORDER: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin
while [ "$1" != -P ]; do shift; done
echo "[download] Destination: $2/Live [x].mp4"
(for i in $(seq 500); do echo x; sleep 0.02; done) >"$2/Live [x].mp4.part" &
wait
"#;

#[test]
fn a_recording_ends_when_paused_and_goes_when_removed() {
    let rig = Rig::new();
    stand_in(&rig, RECORDER);
    fs::create_dir(rig.path("videos")).unwrap();
    fs::write(rig.path("videos/Live [x].webm"), "another job's").unwrap();

    let id = job_id(&rig.ok(&["social", "https://video.example/live", "-o", "videos"]));
    let part = rig.path("videos/Live [x].mp4.part");
    let size = || part.metadata().map_or(0, |m| m.len());
    let end = Instant::now() + Duration::from_secs(20);
    while size() == 0 {
        assert!(Instant::now() < end, "{}\n{}", rig.ok(&["list"]), rig.log());
        std::thread::sleep(Duration::from_millis(20));
    }
    rig.ok(&["pause", &id]);
    let then = size();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(size(), then, "still recording");

    rig.ok(&["remove", "--purge", &id]);
    assert_eq!(names(rig.path("videos")), ["Live [x].webm"]);
}

/// Stands in for yt-dlp on a channel: its videos are the lines of a file,
/// and each that's downloaded is a file with its name in it.
const CHANNEL: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin
for link; do :; done
case " $* " in
*" -J "*)
	printf '{"channel": "Kitchen Diaries", "entries": ['
	sep=
	while read -r id; do
		printf '%s{"id": "%s", "url": "https://video.example/%s", "title": "Video %s"}' "$sep" "$id" "$id" "$id"
		sep=,
	done <"$HOME/channel"
	echo ']}' ;;
*)
	while [ "$1" != -P ]; do shift; done
	file="$2/${link##*/}.mp4"
	if [ -e "$file" ]; then echo "[download] $file has already been downloaded"
	else echo "[download] Destination: $file"; echo "$link" >"$file"; fi
	echo "GODLFILE MoveFiles $file" ;;
esac
"#;

#[test]
fn following_a_channel() {
    let rig = Rig::new();
    stand_in(&rig, CHANNEL);
    let has = |videos: &str| fs::write(rig.path("channel"), videos.replace(' ', "\n") + "\n").unwrap();
    let there = |want: &str| {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let mut all = names(rig.path("videos"));
            all.sort();
            if all.join(" ") == want && !rig.ok(&["list"]).contains("active") {
                return;
            }
            assert!(Instant::now() < end, "{all:?}, not {want:?}\n{}\n{}", rig.ok(&["list"]), rig.log());
            std::thread::sleep(Duration::from_millis(30));
        }
    };
    assert!(rig.ok(&["follow", "list"]).starts_with("You don't follow anyone yet."));
    // Breaks between videos would only make this take longer.
    let set = rig.ask(r#"{"cmd":"set_settings","settings":{"SiteGentle":false}}"#);
    assert!(set.contains(r#""SiteGentle":false"#), "{set}");
    has("b a");
    let link = "https://video.example/playlist/k";
    let said = rig.ok(&["follow", "add", link, "--keep", "2", "-o", "videos", "-p", "720p"]);
    assert!(said.starts_with("Following Kitchen Diaries. "), "{said}");
    assert_eq!(rig.ok(&["follow", "check"]), "Kitchen Diaries: nothing new\n");

    // One of them the user has already, and that isn't godl's to delete.
    fs::create_dir_all(rig.path("videos")).unwrap();
    fs::write(rig.path("videos/c.mp4"), "mine").unwrap();
    has("d c b a");
    assert_eq!(rig.ok(&["follow", "check", "kitchen"]), "Kitchen Diaries: 2 new videos\n");
    there("c.mp4 d.mp4");
    has("f e d c b a");
    rig.ok(&["follow", "check"]);
    there("c.mp4 e.mp4 f.mp4");
    assert_eq!(fs::read_to_string(rig.path("videos/c.mp4")).unwrap(), "mine");

    let set = rig.ok(&["follow", "set", "kitchen", "--download", "no"]);
    assert!(set.contains("only listed") && set.contains("last 2"), "{set}");
    has("g f e d c b a");
    rig.ok(&["follow", "check"]);
    assert_eq!(rig.ok(&["list"]).matches("video.example/g").count(), 0);
    assert!(rig.fails(&["follow", "remove", "cooks"]).contains("don't follow"));
    assert!(rig.ok(&["follow", "remove", "kitchen"]).contains("its videos are kept"));
    there("c.mp4 e.mp4 f.mp4");
}

/// Stands in for yt-dlp on a site that has no sound without the picture.
const ONE_PIECE: &str = r#"#!/bin/sh
PATH=/usr/bin:/bin
all=" $* "
while [ "$1" != -P ]; do shift; done
echo "[download] Destination: $2/V [x].mp4"
echo picture and sound >"$2/V [x].mp4"
case $all in *" -x "*)
	echo "GODLFILE ExtractAudio $2/V [x].mp4"
	echo "[ExtractAudio] Destination: $2/V [x].m4a"
	echo sound >"$2/V [x].m4a"
	rm "$2/V [x].mp4"
	echo "GODLFILE MoveFiles $2/V [x].m4a" ;;
*)
	echo "GODLFILE MoveFiles $2/V [x].mp4" ;;
esac
"#;

#[test]
fn only_the_sound_of_a_video() {
    let rig = Rig::new();
    stand_in(&rig, ONE_PIECE);
    fs::create_dir(rig.path("videos")).unwrap();
    for (preset, name) in [("audio", "V [x].m4a"), ("best", "V [x].mp4")] {
        let id = job_id(&rig.ok(&["social", "https://video.example/v", "-p", preset, "-o", "videos"]));
        rig.wait("completed");
        assert_eq!(names(rig.path("videos")), [name]);
        let known = format!(r#""ResolvedPaths":["{}"]"#, rig.path("videos").join(name).display());
        assert!(rig.ask(r#"{"cmd":"list"}"#).contains(&known), "{known}\n{}", rig.log());
        rig.ok(&["remove", "--purge", &id]);
        assert!(names(rig.path("videos")).is_empty());
    }
}

#[test]
fn several_links_from_a_file() {
    let rig = Rig::new();
    let url = serve(data(1000));
    fs::write(rig.path("links"), format!("# mine\n{url}/a.bin\n\n{url}/a.bin\n")).unwrap();
    let out = rig.ok(&["url", "-i", "links", "-o", "dir"]);
    assert!(out.ends_with("2 job(s) started. Track them with \"godl status\" or \"godl list\".\n"), "{out}");
    let end = Instant::now() + Duration::from_secs(20);
    while rig.ok(&["list"]).matches("completed").count() < 2 {
        assert!(Instant::now() < end, "{}", rig.log());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(rig.path("dir/a.bin").exists() && rig.path("dir/a (2).bin").exists());

    // The same from a pipe.
    let mut c = rig
        .cmd(&["url", "-i", "-", "-o", "piped.bin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(c.stdin.take().unwrap(), "{url}/b.bin").unwrap();
    let r = ran(c.wait_with_output().unwrap());
    assert!(r.ok && r.out.contains(rig.path("piped.bin").to_str().unwrap()), "{}{}", r.out, r.err);
}

#[test]
fn connections() {
    let rig = Rig::new();
    assert!(rig.ok(&["connection", "list"]).starts_with("No connections yet."));
    let add = ["conn", "add", "nas", "--url", "https://dav.example/", "--username", "alice", "--password", "-secret"];
    assert_eq!(rig.ok(&add), "Saved connection \"nas\" (webdav, https://dav.example/)\n");
    assert_eq!(rig.ok(&["connections", "list"]), "NAME  TYPE    USERNAME  URL\nnas   webdav  alice     https://dav.example/\n");
    assert_eq!(rig.ok(&["connection", "rm", "nas"]), "Removed connection \"nas\"\n");
    assert!(rig.fails(&["connection", "rm", "nas"]).contains("not found"));
    assert!(rig.fails(&["connection", "add", "a b", "--url", "http://x"]).contains("only letters"));
    assert!(rig.fails(&["connection", "add", "a", "--url", "ftp://x"]).contains("http:// or https://"));
}

#[test]
fn moving_to_another_computer() {
    let (old, new) = (Rig::new(), Rig::new());
    old.ok(&["connection", "add", "nas", "--url", "https://dav.example/", "--username", "alice", "--password", "dav-secret"]);
    let said = old.ok(&["backup", "plain.godl"]);
    assert!(said.contains("The login of the server “nas”"), "{said}");
    assert!(old.fails(&["backup", "plain.godl"]).contains("--force"));
    assert!(old.fails(&["backup", "x.godl", "--only", "nothing"]).contains("part of a backup; there are settings"));
    old.ok(&["backup", "locked.godl", "--with-passwords", "--password", "correct horse"]);

    let file = old.path("locked.godl");
    let file = file.to_str().unwrap();
    new.fails(&["restore", file, "--password", "correct horse"]);
    new.fails(&["restore", file, "--password", "wrong horse", "--yes"]);
    assert!(new.ok(&["connection", "list"]).starts_with("No connections yet."));
    new.ok(&["restore", file, "--password", "correct horse", "--with-passwords", "--yes"]);
    assert!(new.ok(&["connection", "list"]).contains("nas   webdav  alice"));
}

/// Mistakes that have to be caught without starting a daemon.
#[test]
fn mistakes_and_static_output() {
    let rig = Rig::new();
    for (args, want) in [
        (&["bogus"][..], "bogus"),
        (&["url"], "accepts 1 link, received 0"),
        (&["url", "a", "b"], "accepts 1 link, received 2"),
        (&["url", "x", "--sha256", "abc"], "64-character"),
        (&["url", "x", "-R", "fast"], "fast"),
        (&["url", "-i", "/nonexistent"], "/nonexistent"),
        (&["social", "x", "-p", "9p"], "unknown preset"),
        (&["torrent", "magnet:?x", "--torbox", "--p2p"], "pick one"),
        (&["torrent", "magnet:?x", "--torbox", "--seed-time", "1h"], "isn't seeded from here"),
        (&["torrent", "magnet:?x", "--seed-time", "-1h"], "negative"),
        (&["torrent", "magnet:?x", "--seed-ratio", "-1"], "negative"),
        (&["play", "https://x"], "no media player found"),
        (&["web", "--network", "--local"], "not both"),
        (&["tray", "--install-autostart", "--uninstall-autostart"], "not both"),
        (&["serve", "nowhere"], "nowhere is not a directory"),
        (&["serve", ".", "--insecure-no-auth", "--tls-cert", "x"], "set together"),
    ] {
        let e = rig.fails(args);
        assert!(e.contains(want), "{args:?}: {e}");
    }
    assert!(!rig.path("sock").exists(), "started a daemon");
    assert_eq!(rig.ok(&["--version"]), format!("godl version {}\n", env!("CARGO_PKG_VERSION")));
    assert!(rig.ok(&["social", "--list-presets"]).starts_with("PRESET "));
    assert!(rig.ok(&["connection"]).contains("Usage: godl connection"));
    rig.ok(&["guide", "-o", "guide.html"]);
    assert!(fs::read_to_string(rig.path("guide.html")).unwrap().contains("</html>"));
    for shell in ["bash", "zsh", "fish", "powershell"] {
        assert!(rig.ok(&["completion", shell]).contains("limit-rate"), "{shell}");
    }
}
