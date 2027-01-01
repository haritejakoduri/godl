//! Against a TV of each kind made up here, which does what it's told and
//! fetches what it's given, as real ones do.

use std::os::unix::fs::PermissionsExt;

use axum::{Router, body::Bytes, extract::State, http::HeaderMap, response::IntoResponse, routing::any};
use serde_json::json;
use tokio::{io::AsyncWriteExt, net::TcpListener};

use super::{
    chromecast::{Message, receive},
    *,
};
use crate::{httpserve::Server, webui::try_out};

/// What a made-up TV has been told and given.
#[derive(Default)]
struct Told {
    all: Vec<String>,
    url: String,
    /// What it got from there, with its kind.
    got: Vec<(String, String)>,
    about: String,
    state: &'static str,
    at: f64,
    /// Turns this kind down.
    dislikes: &'static str,
    sink: &'static str,
}

type Shared = Arc<Mutex<Told>>;

async fn fetch(url: String) -> (String, String, HeaderMap) {
    let r = reqwest::Client::builder().no_proxy().build().unwrap().get(url).send().await.unwrap();
    let h = r.headers().clone();
    (h["content-type"].to_str().unwrap().into(), r.text().await.unwrap(), h)
}

const ABOUT: &str = r#"<root><device><friendlyName>Bedroom TV</friendlyName><UDN>uuid:bed</UDN><serviceList>
    <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><controlURL>/av</controlURL></service>
    <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>
    <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>/cm</controlURL></service>
    </serviceList></device></root>"#;

fn between(s: &str, tag: &str) -> String {
    let v = s.split(&format!("<{tag}>")).nth(1).and_then(|r| r.split(&format!("</{tag}>")).next()).unwrap_or_default();
    v.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

async fn smart_tv(State(t): State<Shared>, h: HeaderMap, body: Bytes) -> axum::response::Response {
    let Some(action) = h.get("soapaction").map(|a| a.to_str().unwrap().trim_matches('"').rsplit('#').next().unwrap().to_string()) else {
        return ABOUT.into_response();
    };
    let body = String::from_utf8(body.to_vec()).unwrap();
    let fault = || {
        let e = "<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>714</errorCode><errorDescription>Illegal MIME-type</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>";
        (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e).into_response()
    };
    if !action.starts_with("Get") {
        let what = [between(&body, "Target"), between(&body, "DesiredVolume")].concat();
        t.lock().unwrap().all.push(format!("{action} {what}").trim().into());
    }
    let mut said = String::new();
    match action.as_str() {
        "SetAVTransportURI" => {
            let (url, about) = (between(&body, "CurrentURI"), between(&body, "CurrentURIMetaData"));
            let mut t = t.lock().unwrap();
            if !t.dislikes.is_empty() && about.contains(t.dislikes) {
                return fault();
            }
            (t.url, t.about, t.at) = (url, about, 0.0);
        }
        "Play" => {
            let url = t.lock().unwrap().url.clone();
            let (kind, body, headers) = fetch(url).await;
            assert!(headers.contains_key("contentfeatures.dlna.org"));
            let mut t = t.lock().unwrap();
            t.got.push((kind, body));
            t.state = "PLAYING";
        }
        "Pause" => t.lock().unwrap().state = "PAUSED_PLAYBACK",
        "Stop" => t.lock().unwrap().state = "STOPPED",
        "Seek" => {
            let to = between(&body, "Target");
            t.lock().unwrap().at = to.split(':').fold(0.0, |all, n| all * 60.0 + n.parse::<f64>().unwrap()) + 1.0;
        }
        "GetTransportInfo" => said = format!("<CurrentTransportState>{}</CurrentTransportState>", t.lock().unwrap().state),
        "GetPositionInfo" => {
            let mut t = t.lock().unwrap();
            t.at += 1.0;
            said = format!("<RelTime>0:{:02}:{:02}</RelTime>", t.at as u64 / 60, t.at as u64 % 60);
        }
        "GetVolume" => said = "<CurrentVolume>30</CurrentVolume>".into(),
        "GetProtocolInfo" => said = format!("<Source></Source><Sink>{}</Sink>", t.lock().unwrap().sink),
        _ => {}
    }
    format!("<s:Envelope><s:Body><u:{action}Response>{said}</u:{action}Response></s:Body></s:Envelope>").into_response()
}

/// Speaks as a Chromecast does, over TLS with a certificate of its own.
async fn chromecast(l: TcpListener, t: Shared) {
    let made = rcgen::generate_simple_self_signed(vec!["it".into()]).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(rustls::crypto::CryptoProvider::get_default().unwrap().clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let mut s = tokio_rustls::TlsAcceptor::from(Arc::new(tls)).accept(l.accept().await.unwrap().0).await.unwrap();
    let mut open = false;
    let mut volume = 0.5;
    while let Ok(m) = receive(&mut s).await {
        let q: Value = serde_json::from_str(&m.said).unwrap();
        let kind = q["type"].as_str().unwrap();
        if !["PING", "PONG", "GET_STATUS"].contains(&kind) {
            t.lock().unwrap().all.push(format!("{kind} {}", q["currentTime"]).trim_end_matches(" null").into());
        }
        let app = m.to != "receiver-0";
        let mut answers = vec![];
        match kind {
            "PING" => answers.push(json!({ "type": "PONG" })),
            "CONNECT" | "PONG" => continue,
            "LOAD" => {
                let url = q["media"]["contentId"].as_str().unwrap().to_string();
                let kind = q["media"]["contentType"].as_str().unwrap().to_string();
                let (got, body, _) = fetch(url.clone()).await;
                assert_eq!(got, kind);
                let subs = q["media"]["tracks"][0]["trackContentId"].as_str().map(String::from);
                let subs = match subs {
                    Some(u) => fetch(u).await.1,
                    None => String::new(),
                };
                let mut t = t.lock().unwrap();
                t.got.push((got.clone(), body));
                (t.url, t.about) = (url, subs);
                if !t.dislikes.is_empty() && body_is(&t) {
                    answers.push(json!({ "type": "LOAD_FAILED" }));
                } else {
                    (t.state, t.at) = ("PLAYING", q["currentTime"].as_f64().unwrap());
                }
            }
            "PLAY" => t.lock().unwrap().state = "PLAYING",
            "PAUSE" => t.lock().unwrap().state = "PAUSED",
            "SEEK" => t.lock().unwrap().at = q["currentTime"].as_f64().unwrap(),
            "LAUNCH" => open = true,
            "STOP" => open = false,
            "SET_VOLUME" => volume = q["volume"]["level"].as_f64().unwrap(),
            _ => {}
        }
        if answers.is_empty() {
            answers.push(if app {
                let mut t = t.lock().unwrap();
                t.at += 1.0;
                json!({ "type": "MEDIA_STATUS", "status": [{ "mediaSessionId": 7, "playerState": t.state, "currentTime": t.at }] })
            } else {
                let app = json!({ "appId": "CC1AD845", "transportId": "web-1", "sessionId": "s1" });
                let apps = if open { json!([app]) } else { json!([]) };
                json!({ "type": "RECEIVER_STATUS", "status": { "applications": apps, "volume": { "level": volume } } })
            });
        }
        for mut a in answers {
            a["requestId"] = q["requestId"].clone();
            let m = Message { from: m.to.clone(), to: m.from.clone(), about: m.about.clone(), said: a.to_string() };
            s.write_all(&m.encode()).await.unwrap();
        }
    }
}

fn body_is(t: &Told) -> bool {
    t.got.last().is_some_and(|(kind, body)| kind == t.dislikes && body == "the film")
}

struct Home {
    dir: tempfile::TempDir,
    what: Showing,
    left: Arc<Mutex<Vec<f64>>>,
    caster: Caster,
    told: Shared,
    _tv: Option<Server>,
}

/// A home with a film in it and one TV.
async fn home(film: &str, codecs: &str, cast: bool, told: Told) -> Home {
    let dir = tempfile::tempdir().unwrap();
    let probe = format!(
        r#"case "$*" in *read_intervals*) echo 60.5, ;; *) echo '{{"format":{{"duration":"600"}},"streams":[{codecs},{{"codec_type":"subtitle","codec_name":"srt"}}]}}' ;; esac"#
    );
    let ffmpeg = r#"case "$*" in *webvtt*) printf 'WEBVTT\n\n01:10.000 --> 01:12.000\nHello\n' ;; *) echo "made: $*" ;; esac"#;
    for (name, script) in [("ffmpeg", ffmpeg), ("ffprobe", &probe)] {
        let p = dir.path().join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let film = dir.path().join(film);
    std::fs::write(&film, "the film").unwrap();
    let left: Arc<Mutex<Vec<f64>>> = Default::default();
    let l = left.clone();
    let (_, _, what) = try_out(dir.path(), &film, move |_, at, _| l.lock().unwrap().push(at)).await;
    let told = Arc::new(Mutex::new(Told { state: "STOPPED", ..told }));
    let caster = Caster::default();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let tv = if cast {
        crate::httpx::init_tls();
        tokio::spawn(chromecast(l, told.clone()));
        caster.knows(Tv { id: "tv".into(), name: "Living room TV".into(), model: String::new(), sound_only: false, how: How::Cast(at) });
        None
    } else {
        let s = Server::start(l, None, Router::new().fallback(any(smart_tv)).with_state(told.clone()));
        caster.knows(Tv { id: "tv".into(), ..dlna::look(&format!("http://{at}/")).await.unwrap() });
        Some(s)
    };
    Home { dir, what, left, caster, told, _tv: tv }
}

impl Home {
    async fn play(&self, wish: Wish) {
        self.caster.start("tv", self.what.clone(), wish, self.dir.path().join("tv")).await.unwrap();
    }

    async fn until(&self, what: &str, f: impl Fn(&Option<Showed>) -> bool) -> Option<Showed> {
        let start = Instant::now();
        loop {
            let s = self.caster.showed();
            if f(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(15), "never {what}: {s:?} {:?}", self.told.lock().unwrap().all);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn playing(&self) -> Showed {
        self.until("playing", |s| s.as_ref().is_some_and(|s| s.phase == Phase::Playing)).await.unwrap()
    }

    fn told(&self) -> Vec<String> {
        self.told.lock().unwrap().all.clone()
    }
}

const H264: &str = r#"{"codec_type":"video","codec_name":"h264"},{"codec_type":"audio","codec_name":"aac"}"#;
const DTS: &str = r#"{"codec_type":"video","codec_name":"h264"},{"codec_type":"audio","codec_name":"dts"}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_smart_tv_plays_a_film_as_it_is() {
    let h = home("a.mp4", H264, false, Told { sink: "http-get:*:video/mp4:*,http-get:*:audio/mpeg:*", ..Default::default() }).await;
    h.play(Wish { at: 82.0, title: "Dawn & dusk".into(), play: json!({ "kind": "job" }), ..Default::default() }).await;
    let s = h.playing().await;
    assert_eq!((s.tv.name.as_str(), s.title.as_str(), s.length, s.play), ("Bedroom TV", "Dawn & dusk", 600.0, json!({ "kind": "job" })));
    let s = h.until("told its volume", |s| s.as_ref().is_some_and(|s| s.volume == Some(0.3))).await.unwrap();
    assert!(s.at > 80.0, "{}", s.at);
    assert_eq!(h.told(), ["Stop", "SetAVTransportURI", "Play", "Seek 0:01:22"]);
    {
        let t = h.told.lock().unwrap();
        assert_eq!(t.got, [("video/mp4".to_string(), "the film".to_string())]);
        assert!(t.about.contains("<dc:title>Dawn &amp; dusk</dc:title>") && t.about.contains("duration=\"0:10:00\""), "{}", t.about);
    }
    h.caster.order(Order::Pause).await.unwrap();
    assert_eq!(h.caster.showed().unwrap().phase, Phase::Paused);
    h.caster.order(Order::Volume(0.44)).await.unwrap();
    h.caster.order(Order::Seek(9000.0)).await.unwrap();
    assert_eq!(h.told()[4..], ["Pause", "SetVolume 44", "Seek 0:09:59"], "not past its end");

    // What it's given is behind a token, and gone once it's over.
    let url = h.told.lock().unwrap().url.clone();
    let guess = url.replacen(url.split('/').nth(3).unwrap(), "0123", 1);
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(c.get(guess).send().await.unwrap().status(), 404);
    let part = c.get(&url).header("range", "bytes=4-").send().await.unwrap();
    assert_eq!((part.status().as_u16(), part.text().await.unwrap().as_str()), (206, "film"));
    let was = h.caster.stop().await.unwrap();
    assert!(was.at > 80.0 && h.caster.showed().is_none());
    assert!(h.left.lock().unwrap().last().is_some_and(|at| *at > 80.0), "its place is kept");
    assert_eq!(h.told().last().unwrap(), "Stop");
    assert!(c.get(&url).send().await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smart_tv_skips_sponsor_parts() {
    // Chapters go beside the streams.
    let film = H264.to_string()
        + r#"],"chapters":[{"start_time":"85.0","end_time":"120.0","tags":{"title":"[SponsorBlock]: Sponsor"}},{"start_time":"150.0","end_time":"160.0","tags":{"title":"The rest"}}],"others":[{}"#;
    let h = home("a.mp4", &film, false, Told { sink: "http-get:*:video/mp4:*", ..Default::default() }).await;
    assert_eq!(h.what.info().skip, [[85.0, 120.0]]);
    h.play(Wish { at: 82.0, ..Default::default() }).await;
    h.until("past it", |s| s.as_ref().is_some_and(|s| s.at >= 120.0)).await;
    assert_eq!(h.told()[3..], ["Seek 0:01:22", "Seek 0:02:00"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_smart_tv_turns_down_is_sent_another_way() {
    let sink = "http-get:*:video/x-matroska:*,http-get:*:video/mp2t:*";
    let h = home("a.mkv", H264, false, Told { sink, dislikes: "video/x-matroska", ..Default::default() }).await;
    h.play(Wish { at: 63.0, ..Default::default() }).await;
    let s = h.playing().await;
    assert!(s.at >= 60.5, "from the picture before that: {}", s.at);
    let (kind, made) = h.told.lock().unwrap().got[0].clone();
    assert_eq!(kind, "video/mp2t");
    assert!(made.contains("-ss 60.700") && made.contains("-c:v copy") && made.contains("-f mpegts"), "{made}");
    // Going elsewhere in it is handing it over again.
    h.caster.order(Order::Seek(200.0)).await.unwrap();
    h.until("on again", |s| s.as_ref().is_some_and(|s| s.phase == Phase::Playing && h.told.lock().unwrap().got.len() == 2)).await;
    assert!(h.told().iter().all(|t| !t.starts_with("Seek")));
}

#[tokio::test(flavor = "multi_thread")]
async fn subtitles_are_drawn_on_for_a_smart_tv() {
    let h = home("a.mp4", H264, false, Told { sink: "http-get:*:video/mp4:*", ..Default::default() }).await;
    h.play(Wish { subs: Some(0), at: 30.0, ..Default::default() }).await;
    h.playing().await;
    let (kind, made) = h.told.lock().unwrap().got[0].clone();
    assert_eq!(kind, "video/mpeg", "what they all know, if it names none");
    let file = made.split("subtitles=").nth(1).unwrap().split(',').next().unwrap();
    assert!(made.contains("libx264") && h.dir.path().join("tv").join(file).exists(), "{made}");
    h.caster.stop().await;
    assert_eq!(std::fs::read_dir(h.dir.path().join("tv")).unwrap().count(), 0, "cleared away");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chromecast_plays_a_film_with_subtitles() {
    let h = home("a.mp4", H264, true, Told::default()).await;
    h.play(Wish { subs: Some(0), at: 65.0, ..Default::default() }).await;
    let s = h.playing().await;
    assert!(s.at >= 65.0 && s.volume == Some(0.5), "{s:?}");
    {
        let t = h.told.lock().unwrap();
        assert_eq!(t.got, [("video/mp4".to_string(), "the film".to_string())]);
        assert!(t.about.contains("01:10.000 --> 01:12.000"), "{}", t.about);
    }
    h.caster.order(Order::Pause).await.unwrap();
    h.caster.order(Order::Seek(100.0)).await.unwrap();
    h.caster.order(Order::Play).await.unwrap();
    h.caster.order(Order::Volume(0.2)).await.unwrap();
    assert_eq!(h.told(), ["CONNECT", "LAUNCH", "CONNECT", "LOAD 65.0", "PAUSE", "SEEK 100.0", "PLAY", "SET_VOLUME"]);
    h.until("there", |s| s.as_ref().is_some_and(|s| s.at > 100.0 && s.volume == Some(0.2))).await;
    assert!(h.caster.stop().await.unwrap().at > 100.0);
    assert_eq!(h.told().last().unwrap(), "STOP");
    assert!(h.caster.order(Order::Play).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chromecast_is_sent_what_it_can_play() {
    // Sound it would leave out is converted from the start.
    let h = home("a.mkv", DTS, true, Told::default()).await;
    h.play(Wish { at: 65.0, subs: Some(0), ..Default::default() }).await;
    h.playing().await;
    let (_, made) = h.told.lock().unwrap().got[0].clone();
    assert!(made.contains("-c:v copy") && made.contains("-c:a aac"), "{made}");
    assert!(h.told.lock().unwrap().about.contains("00:00:09.500 --> 00:00:11.500"), "in step with it");

    // And a file it turns down goes another way.
    let h = home("a.mp4", H264, true, Told { dislikes: "video/mp4", ..Default::default() }).await;
    h.play(Wish::default()).await;
    h.playing().await;
    assert_eq!(h.told.lock().unwrap().got.len(), 2);
    // Something else started there ends it here.
    h.told.lock().unwrap().state = "IDLE";
    h.caster.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tv_that_isnt_there() {
    let h = home("a.mp4", H264, false, Told::default()).await;
    let start = |id: &'static str, sound| {
        h.caster.knows(Tv {
            id: "gone".into(),
            name: "Gone".into(),
            model: String::new(),
            sound_only: sound,
            how: How::Cast("127.0.0.1:1".parse().unwrap()),
        });
        h.caster.start(id, h.what.clone(), Wish::default(), h.dir.path().into())
    };
    assert!(start("nope", false).await.is_err());
    assert_eq!(start("gone", true).await.unwrap_err().to_string(), "Gone only plays sound");
    start("gone", false).await.unwrap();
    let s = h.until("given up on", |s| s.as_ref().is_some_and(|s| s.phase == Phase::Failed)).await.unwrap();
    assert!(s.error.contains("reaching the TV"), "{}", s.error);
    // Dismissed, or tried on another.
    h.caster.take_to("tv", h.dir.path().into()).await.unwrap();
    h.playing().await;
    assert!(h.caster.stop().await.is_some() && h.caster.stop().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn tvs_answer_on_the_network() {
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let std::net::SocketAddr::V4(at) = udp.local_addr().unwrap() else { panic!() };
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let page = l.local_addr().unwrap();
    let _tv = Server::start(l, None, Router::new().fallback(any(smart_tv)).with_state(Shared::default()));
    tokio::spawn(async move {
        let mut b = vec![0; 2000];
        loop {
            let (n, from) = udp.recv_from(&mut b).await.unwrap();
            let answer = match b[..n].starts_with(b"M-SEARCH") {
                true => format!("HTTP/1.1 200 OK\r\nLOCATION: http://{page}/it.xml\r\n\r\n").into_bytes(),
                false => find::tests::answer(8009),
            };
            udp.send_to(&answer, from).await.unwrap();
        }
    });
    let ours = std::net::Ipv4Addr::LOCALHOST;
    let (to, mut found) = mpsc::channel(8);
    tokio::join!(find::ssdp(ours, at, to.clone()), find::mdns(ours, at, to));
    let mut names = vec![];
    while let Some(tv) = found.recv().await {
        names.push(tv.name);
    }
    names.sort();
    assert_eq!(names, ["Bedroom TV", "Living room TV"], "each once");
}

#[test]
fn a_tv_with_a_chromecast_in_it_is_one_tv() {
    let tv = |id: &str, name: &str, how| Tv { id: id.into(), name: name.into(), model: String::new(), sound_only: false, how };
    let mut f = Found::default();
    f.add(tv("a", "b", How::Cast("10.0.0.2:8009".parse().unwrap())));
    f.add(tv("a", "B", How::Cast("10.0.0.2:8009".parse().unwrap())));
    f.add(tv("c", "a", How::Cast("10.0.0.3:8009".parse().unwrap())));
    assert_eq!(f.list().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "B"]);
}
