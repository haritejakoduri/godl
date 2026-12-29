//! Chromecasts, and TVs with one built in. One connection, on which both
//! sides send short messages: each a protobuf of a few strings, the last of
//! them JSON.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use rustls::{
    ClientConfig, DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

use super::{Now, Phase, Play};
use crate::httpx;

const CONNECT: &str = "urn:x-cast:com.google.cast.tp.connection";
const BEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const MEDIA: &str = "urn:x-cast:com.google.cast.media";
/// The player every Chromecast comes with.
const PLAYER: &str = "CC1AD845";
const US: &str = "godl";
const TV: &str = "receiver-0";

const REACH: Duration = Duration::from_secs(8);
/// Starting its player takes an old one a while, and opening a film too.
const ANSWER: Duration = Duration::from_secs(25);
const EVERY: Duration = Duration::from_secs(5);
/// It says something at least every time it's asked whether it's there.
const SILENT: Duration = Duration::from_secs(20);
const MOST: usize = 1 << 20;

/// A Chromecast signs its own certificate, and there's nothing to check it
/// against: no name, no authority. Used for this connection and no other;
/// what goes over it is the address of what to play and "pause".
#[derive(Debug)]
struct ItsOwn(CryptoProvider);

impl ServerCertVerifier for ItsOwn {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Message {
    pub from: String,
    pub to: String,
    pub about: String,
    pub said: String,
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut m = vec![0x08, 0]; // version 1.0
        for (field, text) in [(2, &self.from), (3, &self.to), (4, &self.about)] {
            string(&mut m, field, text);
        }
        m.extend([0x28, 0]); // text follows
        string(&mut m, 6, &self.said);
        let mut all = (m.len() as u32).to_be_bytes().to_vec();
        all.extend(m);
        all
    }

    pub fn decode(mut b: &[u8]) -> Result<Self> {
        let mut m = Self { from: String::new(), to: String::new(), about: String::new(), said: String::new() };
        while !b.is_empty() {
            let key = varint(&mut b)?;
            match key & 7 {
                0 => drop(varint(&mut b)?),
                2 => {
                    let n = usize::try_from(varint(&mut b)?)?;
                    let (text, rest) = b.split_at_checked(n).context("cut short")?;
                    b = rest;
                    let to = match key >> 3 {
                        2 => &mut m.from,
                        3 => &mut m.to,
                        4 => &mut m.about,
                        6 => &mut m.said,
                        _ => continue,
                    };
                    *to = String::from_utf8_lossy(text).into_owned();
                }
                _ => bail!("not a message"),
            }
        }
        Ok(m)
    }
}

fn string(to: &mut Vec<u8>, field: u8, text: &str) {
    to.push(field << 3 | 2);
    let mut n = text.len();
    while n >= 0x80 {
        to.push(n as u8 | 0x80);
        n >>= 7;
    }
    to.push(n as u8);
    to.extend(text.as_bytes());
}

fn varint(b: &mut &[u8]) -> Result<u64> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let (first, rest) = b.split_first().context("cut short")?;
        *b = rest;
        n |= u64::from(first & 0x7f) << shift;
        if first & 0x80 == 0 {
            return Ok(n);
        }
    }
    bail!("not a number")
}

pub(super) async fn receive(from: &mut (impl AsyncRead + Unpin)) -> Result<Message> {
    let n = from.read_u32().await? as usize;
    if n > MOST {
        bail!("too long a message");
    }
    let mut b = vec![0; n];
    from.read_exact(&mut b).await?;
    Message::decode(&b)
}

/// What it has said last.
#[derive(Default)]
struct Said {
    /// Our player's name on it and its session, while it's there.
    player: Option<(String, String)>,
    /// What it plays, as it says it.
    media: Value,
    volume: Option<f64>,
    waiting: HashMap<u64, oneshot::Sender<Value>>,
    heard: Option<Instant>,
    gone: bool,
}

pub struct Remote {
    out: mpsc::Sender<Message>,
    said: Arc<Mutex<Said>>,
    next: AtomicU64,
    /// The player and session that are ours.
    ours: (String, String),
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.tasks.iter().for_each(|t| t.abort());
    }
}

impl Remote {
    pub async fn connect(at: SocketAddr) -> Result<Self> {
        httpx::init_tls();
        let provider = CryptoProvider::get_default().context("no TLS")?.clone();
        let config = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(ItsOwn(provider.as_ref().clone())))
            .with_no_client_auth();
        let open = async {
            let s = TcpStream::connect(at).await?;
            let _ = s.set_nodelay(true);
            tokio_rustls::TlsConnector::from(Arc::new(config)).connect(ServerName::IpAddress(at.ip().into()), s).await
        };
        let s = timeout(REACH, open).await.context("the TV doesn’t answer")?.context("reaching the TV")?;
        let (from, to) = tokio::io::split(s);
        Self::begin(from, to).await
    }

    async fn begin(from: impl AsyncRead + Unpin + Send + 'static, to: impl AsyncWrite + Unpin + Send + 'static) -> Result<Self> {
        let (out, orders) = mpsc::channel(32);
        let said: Arc<Mutex<Said>> = Default::default();
        let tasks = [tokio::spawn(hear(from, said.clone(), out.clone())), tokio::spawn(speak(to, orders))];
        let mut r = Self { out, said, next: AtomicU64::new(1), ours: Default::default(), tasks };
        r.send(TV, CONNECT, json!({ "type": "CONNECT" })).await?;
        let answer = r.ask(TV, RECEIVER, json!({ "type": "LAUNCH", "appId": PLAYER })).await?;
        if answer["type"] == "LAUNCH_ERROR" {
            bail!("the TV couldn’t open its player ({})", answer["reason"].as_str().unwrap_or("no reason given"));
        }
        // It may first say that it's opening it.
        let end = Instant::now() + ANSWER;
        r.ours = loop {
            if let Some(p) = r.said.lock().unwrap().player.clone() {
                break p;
            }
            if Instant::now() > end {
                bail!("the TV didn’t open its player");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        r.send(&r.ours.0, CONNECT, json!({ "type": "CONNECT" })).await?;
        Ok(r)
    }

    async fn send(&self, to: &str, about: &str, what: Value) -> Result<()> {
        let m = Message { from: US.into(), to: to.into(), about: about.into(), said: what.to_string() };
        self.out.send(m).await.map_err(|_| anyhow!("the TV has gone"))
    }

    async fn ask(&self, to: &str, about: &str, mut what: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        what["requestId"] = id.into();
        let (tell, answer) = oneshot::channel();
        self.said.lock().unwrap().waiting.insert(id, tell);
        self.send(to, about, what).await?;
        let answer = timeout(ANSWER, answer).await;
        self.said.lock().unwrap().waiting.remove(&id);
        answer.context("the TV doesn’t answer")?.context("the TV has gone")
    }

    /// Something for its player, which is busy with one thing at a time.
    async fn media(&self, mut what: Value) -> Result<()> {
        let id = self.said.lock().unwrap().media["mediaSessionId"].clone();
        what["mediaSessionId"] = id;
        let answer = self.ask(&self.ours.0, MEDIA, what).await?;
        match answer["type"].as_str().unwrap_or_default() {
            "MEDIA_STATUS" => Ok(()),
            other => bail!("the TV says no ({other})"),
        }
    }

    pub async fn load(&mut self, p: &Play) -> Result<()> {
        let mut media = json!({
            "contentId": p.url,
            "contentType": p.kind,
            "streamType": if p.length > 0.0 { "BUFFERED" } else { "LIVE" },
            "metadata": { "metadataType": if p.picture { 0 } else { 3 }, "title": p.title },
        });
        if p.length > 0.0 {
            media["duration"] = p.length.into();
        }
        let mut load = json!({ "type": "LOAD", "sessionId": self.ours.1, "autoplay": true, "currentTime": p.at });
        if let Some(subs) = &p.subs {
            media["tracks"] = json!([{ "trackId": 1, "type": "TEXT", "subtype": "SUBTITLES", "trackContentId": subs,
                "trackContentType": "text/vtt", "name": "Subtitles", "language": "en" }]);
            media["textTrackStyle"] = json!({ "backgroundColor": "#00000000", "foregroundColor": "#FFFFFFFF", "edgeType": "OUTLINE",
                "edgeColor": "#000000FF", "fontScale": 1.0 });
            load["activeTrackIds"] = json!([1]);
        }
        load["media"] = media;
        self.said.lock().unwrap().media = Value::Null;
        let answer = self.ask(&self.ours.0, MEDIA, load).await?;
        match answer["type"].as_str().unwrap_or_default() {
            "MEDIA_STATUS" => Ok(()),
            other => bail!("the TV couldn’t play it ({other})"),
        }
    }

    pub async fn now(&mut self) -> Result<Now> {
        {
            let s = self.said.lock().unwrap();
            if s.gone || s.heard.is_some_and(|h| h.elapsed() > SILENT) {
                bail!("the TV has gone");
            }
            // Somebody sent it something else, or home.
            if s.player.as_ref() != Some(&self.ours) {
                return Ok(Now { phase: Phase::Over, at: 0.0, volume: s.volume });
            }
        }
        self.ask(&self.ours.0, MEDIA, json!({ "type": "GET_STATUS" })).await?;
        let s = self.said.lock().unwrap();
        let m = &s.media;
        let phase = match (m["playerState"].as_str().unwrap_or_default(), m["idleReason"].as_str().unwrap_or_default()) {
            ("PLAYING", _) => Phase::Playing,
            ("PAUSED", _) => Phase::Paused,
            ("IDLE", "ERROR") => Phase::Failed,
            ("IDLE", "FINISHED" | "CANCELLED" | "INTERRUPTED") => Phase::Over,
            _ => Phase::Loading,
        };
        Ok(Now { phase, at: m["currentTime"].as_f64().unwrap_or(0.0), volume: s.volume })
    }

    pub async fn play(&self) -> Result<()> {
        self.media(json!({ "type": "PLAY" })).await
    }

    pub async fn pause(&self) -> Result<()> {
        self.media(json!({ "type": "PAUSE" })).await
    }

    pub async fn seek(&self, t: f64) -> Result<()> {
        self.media(json!({ "type": "SEEK", "currentTime": t })).await
    }

    /// Closes the player, which takes the TV back to what it shows itself.
    pub async fn stop(&self) -> Result<()> {
        self.ask(TV, RECEIVER, json!({ "type": "STOP", "sessionId": self.ours.1 })).await.map(drop)
    }

    pub async fn set_volume(&mut self, v: f64) -> Result<()> {
        self.ask(TV, RECEIVER, json!({ "type": "SET_VOLUME", "volume": { "level": v } })).await.map(drop)
    }
}

async fn speak(mut to: impl AsyncWrite + Unpin, mut orders: mpsc::Receiver<Message>) {
    let mut beat = tokio::time::interval(EVERY);
    loop {
        let m = tokio::select! {
            m = orders.recv() => match m {
                Some(m) => m,
                None => return,
            },
            _ = beat.tick() => Message { from: US.into(), to: TV.into(), about: BEAT.into(), said: r#"{"type":"PING"}"#.into() },
        };
        if to.write_all(&m.encode()).await.is_err() || to.flush().await.is_err() {
            return;
        }
    }
}

async fn hear(mut from: impl AsyncRead + Unpin, said: Arc<Mutex<Said>>, out: mpsc::Sender<Message>) {
    while let Ok(m) = receive(&mut from).await {
        said.lock().unwrap().heard = Some(Instant::now());
        let Ok(what) = serde_json::from_str::<Value>(&m.said) else { continue };
        let mut answer = None;
        {
            let mut s = said.lock().unwrap();
            match (m.about.as_str(), what["type"].as_str().unwrap_or_default()) {
                (BEAT, "PING") => answer = Some(r#"{"type":"PONG"}"#),
                (RECEIVER, "RECEIVER_STATUS") => {
                    let status = &what["status"];
                    if let Some(v) = status["volume"]["level"].as_f64() {
                        s.volume = Some(if status["volume"]["muted"] == true { 0.0 } else { v });
                    }
                    let apps = status["applications"].as_array();
                    let ours = apps.and_then(|a| a.iter().find(|a| a["appId"] == PLAYER));
                    let text = |v: &Value| v.as_str().map(String::from);
                    s.player = ours.and_then(|a| Some((text(&a["transportId"])?, text(&a["sessionId"])?)));
                }
                (MEDIA, "MEDIA_STATUS") => {
                    // What isn't said hasn't changed.
                    if let Some(now) = what["status"][0].as_object() {
                        if !s.media.is_object() || s.media["mediaSessionId"] != what["status"][0]["mediaSessionId"] {
                            s.media = json!({});
                        }
                        for (k, v) in now {
                            s.media[k] = v.clone();
                        }
                    }
                }
                (CONNECT, "CLOSE") if s.player.as_ref().is_some_and(|p| p.0 == m.from) => s.player = None,
                _ => {}
            }
            if let Some(w) = what["requestId"].as_u64().and_then(|id| s.waiting.remove(&id)) {
                let _ = w.send(what);
            }
        }
        if let Some(said) = answer {
            let _ = out.send(Message { from: US.into(), to: m.from, about: BEAT.into(), said: said.into() }).await;
        }
    }
    let mut s = said.lock().unwrap();
    s.gone = true;
    s.waiting.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_there_and_back() {
        let m = Message { from: "a".into(), to: "b".into(), about: "urn:x".into(), said: "é".repeat(300) };
        let b = m.encode();
        assert_eq!(u32::from_be_bytes(b[..4].try_into().unwrap()) as usize, b.len() - 4);
        assert_eq!(b[4..10], [0x08, 0, 0x12, 1, b'a', 0x1a]);
        assert_eq!(Message::decode(&b[4..]).unwrap(), m);
        for n in 5..b.len() {
            let _ = Message::decode(&b[4..n]);
        }
        assert!(Message::decode(&[0x32, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_err());
        assert!(Message::decode(&[0xff; 12]).is_err());
    }
}
