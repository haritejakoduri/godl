//! Smart TVs, spoken to as UPnP has it: a page that says what the TV is,
//! and orders in SOAP.

use std::{net::SocketAddr, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use quick_xml::{Reader, escape::escape, events::Event};
use url::Url;

use super::{How, Now, Phase, Play, Tv, find::nearby};
use crate::httpx;

const TIMEOUT: Duration = Duration::from_secs(8);
/// How often it's asked before it's taken at its word that it's stopped.
const IDLE: u32 = 8;
/// Of anything a TV says. The longest is the list of what it plays.
const MOST: usize = 1 << 20;

const AV: &str = "urn:schemas-upnp-org:service:AVTransport:";
const SOUND: &str = "urn:schemas-upnp-org:service:RenderingControl:";
const PLAYS: &str = "urn:schemas-upnp-org:service:ConnectionManager:";

/// Said with everything it's sent: it may seek, and it's a film to play and
/// not a file to keep.
pub const FEATURES: &str = "DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
/// And of what's converted on the way, which only goes forward.
pub const FEATURES_LIVE: &str = "DLNA.ORG_OP=00;DLNA.ORG_CI=1;DLNA.ORG_FLAGS=01700000000000000000000000000000";

/// Where a service takes its orders, and which version of it that is.
#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    kind: String,
    url: Url,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Renderer {
    av: Service,
    sound: Option<Service>,
    plays: Option<Service>,
}

fn client() -> Result<reqwest::Client> {
    httpx::init_tls();
    // Not by way of any proxy, nor on to wherever a TV may point.
    let c = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(TIMEOUT);
    Ok(c.build()?)
}

async fn text(mut r: reqwest::Response) -> Result<String> {
    let mut all = vec![];
    while let Some(c) = r.chunk().await? {
        if all.len() + c.len() > MOST {
            bail!("it said too much");
        }
        all.extend_from_slice(&c);
    }
    Ok(String::from_utf8_lossy(&all).into_owned())
}

/// Asks a device what it is.
pub async fn look(at: &str) -> Result<Tv> {
    let base = Url::parse(at)?;
    let r = client()?.get(base.clone()).send().await?.error_for_status()?;
    describe(&text(r).await?, &base)
}

/// Every element with text in it, by its name without a prefix, and the
/// names it's in.
fn elements(xml: &str, mut each: impl FnMut(&[String], &str)) -> Result<()> {
    let mut r = Reader::from_str(xml);
    r.config_mut().check_end_names = false;
    let (mut path, mut said): (Vec<String>, _) = (vec![], String::new());
    loop {
        match r.read_event()? {
            Event::Start(e) => {
                path.push(String::from_utf8_lossy(e.local_name().as_ref()).into_owned());
                said.clear();
                if path.len() > 64 {
                    bail!("it goes too deep");
                }
            }
            Event::End(_) => {
                each(&path, said.trim());
                path.pop();
                said.clear();
            }
            Event::Text(t) => said += &t.decode()?,
            Event::CData(t) => said += &t.decode()?,
            Event::GeneralRef(e) => match e.resolve_char_ref()? {
                Some(c) => said.push(c),
                None => said += quick_xml::escape::resolve_predefined_entity(&e.decode()?).unwrap_or_default(),
            },
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn describe(xml: &str, at: &Url) -> Result<Tv> {
    // The outermost device is what it's called, if several are in one.
    let (mut name, mut model, mut id) = (String::new(), String::new(), String::new());
    let (mut kind, mut order) = (String::new(), String::new());
    let mut services = vec![];
    elements(xml, |path, said| {
        let last = path.last().map_or("", |s| s.as_str());
        let first = |to: &mut String| {
            if to.is_empty() {
                *to = said.into();
            }
        };
        match last {
            "friendlyName" => first(&mut name),
            "modelName" => first(&mut model),
            "UDN" => first(&mut id),
            "serviceType" => kind = said.into(),
            "controlURL" => order = said.into(),
            "service" => services.push((std::mem::take(&mut kind), std::mem::take(&mut order))),
            _ => {}
        }
    })?;
    let service = |what: &str| {
        let (kind, order) = services.iter().find(|(k, _)| k.starts_with(what))?;
        let url = at.join(order).ok()?;
        // It speaks for itself and nobody else.
        (url.host() == at.host() && url.scheme() == "http").then(|| Service { kind: kind.clone(), url })
    };
    let av = service(AV).context("it doesn’t play what it’s sent")?;
    let name = if name.is_empty() { "TV".into() } else { name };
    Ok(Tv {
        id: format!("tv:{}", if id.is_empty() { at.as_str() } else { &id }),
        // Some say what they are and where: "[TV] Samsung", "TV (192.168.1.9)".
        name: name.trim_start_matches("[TV] ").split(" (192.").next().unwrap_or_default().into(),
        model,
        sound_only: false,
        how: How::Dlna(Box::new(Renderer { av, sound: service(SOUND), plays: service(PLAYS) })),
    })
}

impl Renderer {
    pub fn address(&self) -> Option<SocketAddr> {
        let ip = self.av.url.host_str()?.parse().ok().filter(|ip| nearby(*ip))?;
        Some(SocketAddr::new(ip, self.av.url.port_or_known_default()?))
    }
}

/// How one TV is told what to do.
pub struct Remote {
    tv: Renderer,
    client: reqwest::Client,
    polls: u32,
    volume: Option<f64>,
    /// Whether it has played since it was last sent something.
    played: bool,
    /// How often it has said since that it does nothing.
    idle: u32,
}

/// An order the TV turned down.
#[derive(Debug, thiserror::Error)]
#[error("the TV says: {what} ({code})")]
pub struct Refused {
    code: String,
    what: String,
}

impl Remote {
    pub fn new(tv: Renderer) -> Result<Self> {
        Ok(Self { tv, client: client()?, polls: 0, volume: None, played: false, idle: 0 })
    }

    async fn tell(&self, s: &Service, action: &str, args: &[(&str, &str)]) -> Result<Vec<(String, String)>> {
        let args: String = args.iter().map(|(k, v)| format!("<{k}>{}</{k}>", escape(*v))).collect();
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\">{args}</u:{action}></s:Body></s:Envelope>",
            s.kind
        );
        let r = self.client.post(s.url.clone()).header("content-type", "text/xml; charset=\"utf-8\"");
        let r = r.header("soapaction", format!("\"{}#{action}\"", s.kind)).body(body).send().await.context("the TV doesn’t answer")?;
        let ok = r.status().is_success();
        let status = httpx::status_text(r.status());
        let mut said = vec![];
        let read = elements(&text(r).await?, |path, v| said.extend(path.last().map(|k| (k.clone(), v.to_string()))));
        if !ok {
            let get = |k: &str| said.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let what = get("errorDescription");
            return Err(Refused { code: get("errorCode"), what: if what.is_empty() { status.to_string() } else { what } }.into());
        }
        read?;
        Ok(said)
    }

    async fn av(&self, action: &str, args: &[(&str, &str)]) -> Result<Vec<(String, String)>> {
        let all: Vec<_> = [("InstanceID", "0")].iter().chain(args).copied().collect();
        self.tell(&self.tv.av, action, &all).await
    }

    /// The kinds of files it says it plays; none if it doesn't say.
    pub async fn takes(&self) -> Vec<String> {
        let Some(s) = &self.tv.plays else { return vec![] };
        let said = self.tell(s, "GetProtocolInfo", &[]).await.unwrap_or_default();
        let sink = said.iter().find(|(k, _)| k == "Sink").map(|(_, v)| v.as_str()).unwrap_or_default();
        let mut all: Vec<String> = vec![];
        for kind in sink.split(',').filter(|p| p.trim().starts_with("http-get:")).filter_map(|p| p.split(':').nth(2)) {
            let kind = kind.to_lowercase();
            if !all.contains(&kind) {
                all.push(kind);
            }
        }
        all
    }

    pub async fn load(&mut self, p: &Play) -> Result<()> {
        (self.played, self.idle) = (false, 0);
        // Some won't take another before the last is over, and some turn
        // that down when there's nothing.
        let _ = self.av("Stop", &[]).await;
        self.av("SetAVTransportURI", &[("CurrentURI", &p.url), ("CurrentURIMetaData", &about(p))]).await?;
        self.av("Play", &[("Speed", "1")]).await?;
        if p.at > 0.0 {
            // They only seek in what they're playing.
            for _ in 0..40 {
                if matches!(self.phase().await?, Phase::Playing) {
                    self.played = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.seek(p.at).await.map_err(|e| e.context(super::NoSeek))?;
        }
        Ok(())
    }

    async fn phase(&self) -> Result<Phase> {
        let said = self.av("GetTransportInfo", &[]).await?;
        let get = |k: &str| said.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or_default();
        Ok(match get("CurrentTransportState") {
            _ if get("CurrentTransportStatus") == "ERROR_OCCURRED" => Phase::Failed,
            "PLAYING" => Phase::Playing,
            "PAUSED_PLAYBACK" => Phase::Paused,
            "STOPPED" | "NO_MEDIA_PRESENT" => Phase::Over,
            _ => Phase::Loading,
        })
    }

    pub async fn now(&mut self) -> Result<Now> {
        let mut phase = self.phase().await?;
        self.played |= matches!(phase, Phase::Playing | Phase::Paused);
        if phase == Phase::Over && !self.played {
            // It may not have begun. If it doesn't, that's how these say no.
            self.idle += 1;
            phase = if self.idle > IDLE { Phase::Failed } else { Phase::Loading };
        }
        let said = self.av("GetPositionInfo", &[]).await?;
        let at = said.iter().find(|(k, _)| k == "RelTime").and_then(|(_, v)| seconds(v)).unwrap_or(0.0);
        if self.polls.is_multiple_of(4) {
            self.volume = self.ask_volume().await;
        }
        self.polls = self.polls.wrapping_add(1);
        Ok(Now { phase, at, volume: self.volume })
    }

    async fn ask_volume(&self) -> Option<f64> {
        let s = self.tv.sound.as_ref()?;
        let said = self.tell(s, "GetVolume", &[("InstanceID", "0"), ("Channel", "Master")]).await.ok()?;
        let v = said.iter().find(|(k, _)| k == "CurrentVolume")?.1.parse::<f64>().ok()?;
        Some((v / 100.0).clamp(0.0, 1.0))
    }

    pub async fn play(&self) -> Result<()> {
        self.av("Play", &[("Speed", "1")]).await.map(drop)
    }

    pub async fn pause(&self) -> Result<()> {
        self.av("Pause", &[]).await.map(drop)
    }

    pub async fn seek(&self, t: f64) -> Result<()> {
        self.av("Seek", &[("Unit", "REL_TIME"), ("Target", &clock(t))]).await.map(drop)
    }

    pub async fn stop(&self) -> Result<()> {
        self.av("Stop", &[]).await.map(drop)
    }

    pub async fn set_volume(&mut self, v: f64) -> Result<()> {
        let s = self.tv.sound.as_ref().ok_or_else(|| anyhow!("this TV only takes its own remote for that"))?;
        let to = (v * 100.0).round().to_string();
        self.tell(s, "SetVolume", &[("InstanceID", "0"), ("Channel", "Master"), ("DesiredVolume", &to)]).await?;
        self.volume = Some(v);
        Ok(())
    }
}

/// What the TV may show of it, and what it needs to know to play it.
fn about(p: &Play) -> String {
    let (class, title) = (if p.picture { "videoItem" } else { "audioItem.musicTrack" }, escape(&p.title));
    let long = if p.length > 0.0 { format!(" duration=\"{}\"", clock(p.length)) } else { String::new() };
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"0\" parentID=\"-1\" restricted=\"1\"><dc:title>{title}</dc:title>\
         <upnp:class>object.item.{class}</upnp:class><res protocolInfo=\"http-get:*:{}:{}\"{long}>{}</res></item></DIDL-Lite>",
        p.kind,
        if p.seeks { FEATURES } else { FEATURES_LIVE },
        escape(&p.url)
    )
}

fn clock(t: f64) -> String {
    let t = t.max(0.0) as u64;
    format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// "1:02:03.5" in seconds. Not known, it's NOT_IMPLEMENTED.
fn seconds(s: &str) -> Option<f64> {
    s.split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok().filter(|p| p.is_finite() && *p >= 0.0)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TV: &str = r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>
        <deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType><friendlyName>[TV] Mum &amp; Dad’s</friendlyName>
        <modelName>UE55</modelName><UDN>uuid:12-ab</UDN><serviceList>
        <service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType><controlURL>/rc</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType><SCPDURL>/x</SCPDURL><controlURL>AV/go?x=1&amp;y=2</controlURL></service>
        <service><serviceType>urn:schemas-upnp-org:service:ConnectionManager:1</serviceType><controlURL>http://10.9.9.9/cm</controlURL></service>
        </serviceList></device></root>"#;

    #[test]
    fn reads_what_a_tv_is() {
        let tv = describe(TV, &Url::parse("http://192.168.1.9:9197/dmr/it.xml").unwrap()).unwrap();
        assert_eq!((tv.id.as_str(), tv.name.as_str(), tv.model.as_str()), ("tv:uuid:12-ab", "Mum & Dad’s", "UE55"));
        let How::Dlna(r) = tv.how else { panic!() };
        assert_eq!(r.av.url.as_str(), "http://192.168.1.9:9197/dmr/AV/go?x=1&y=2");
        assert_eq!(r.sound.as_ref().unwrap().url.as_str(), "http://192.168.1.9:9197/rc");
        assert_eq!(r.plays, None, "it can't send orders elsewhere");
        assert_eq!(r.address().unwrap().to_string(), "192.168.1.9:9197");
        assert!(describe("<root><device/></root>", &Url::parse("http://192.168.1.9/").unwrap()).is_err());
    }

    #[test]
    fn times() {
        assert_eq!((clock(3723.9), clock(-1.0)), ("1:02:03".into(), "0:00:00".into()));
        assert_eq!((seconds("1:02:03.5"), seconds("NOT_IMPLEMENTED"), seconds("")), (Some(3723.5), None, None));
    }
}
