//! Finds the TVs on the home network by asking all of it at once. Two
//! ways: UPnP's, which most smart TVs answer to, and Google's, which
//! Chromecasts and TVs with one built in do.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};

use anyhow::{Result, bail};
use futures_util::{StreamExt, stream::FuturesUnordered};
use tokio::{net::UdpSocket, sync::mpsc};

use super::{How, Tv, dlna};

/// How long to listen for answers. TVs may take up to two of them.
const LISTEN: Duration = Duration::from_millis(3500);
/// A question or its answer gets lost now and then on Wi-Fi.
const ASK_AGAIN: Duration = Duration::from_millis(900);
/// More than a home has.
const MOST: usize = 64;

const SSDP: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900);
const MDNS: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 5353);
const CAST_SERVICE: &str = "_googlecast._tcp.local";

/// Whether an address is in the home rather than out on the internet.
/// Nothing else is ever talked to, whatever an answer says.
pub fn nearby(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || (cfg!(test) && ip.is_loopback()),
        IpAddr::V6(_) => false,
    }
}

/// Asks, and hands over each TV that answers.
pub async fn search(found: mpsc::Sender<Tv>) {
    let ours: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() && nearby(ip.into()) => Some(ip),
            _ => None,
        })
        .collect();
    let found = &found;
    let mut all: FuturesUnordered<_> =
        ours.into_iter().map(|ip| async move { tokio::join!(ssdp(ip, SSDP, found.clone()), mdns(ip, MDNS, found.clone())) }).collect();
    while all.next().await.is_some() {}
}

async fn asker(from: Ipv4Addr) -> Result<UdpSocket> {
    let s = UdpSocket::bind((from, 0)).await?;
    // Out by this network, and not whichever the system likes best.
    socket2::SockRef::from(&s).set_multicast_if_v4(&from)?;
    s.set_multicast_ttl_v4(2)?;
    Ok(s)
}

/// Sends `questions` and hands each answer to `heard` until it's been long
/// enough.
async fn ask(s: &UdpSocket, to: SocketAddrV4, questions: &[Vec<u8>], mut heard: impl FnMut(&[u8], SocketAddr)) {
    let end = tokio::time::Instant::now() + LISTEN;
    let mut again = tokio::time::interval(ASK_AGAIN);
    let mut asked = 0;
    let mut buf = vec![0; 9000];
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(end) => return,
            _ = again.tick(), if asked < 3 => {
                asked += 1;
                for q in questions {
                    let _ = s.send_to(q, to).await;
                }
            }
            got = s.recv_from(&mut buf) => match got {
                Ok((n, from)) if nearby(from.ip()) => heard(&buf[..n], from),
                // Windows reports a closed port on the next read.
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            },
        }
    }
}

pub(super) async fn ssdp(ours: Ipv4Addr, to: SocketAddrV4, found: mpsc::Sender<Tv>) {
    let Ok(s) = asker(ours).await else { return };
    let ask_for = |what: &str| {
        format!("M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {what}\r\n\r\n").into_bytes()
    };
    let questions = [ask_for("urn:schemas-upnp-org:device:MediaRenderer:1"), ask_for("urn:schemas-upnp-org:service:AVTransport:1")];
    let mut seen: Vec<String> = vec![];
    ask(&s, to, &questions, |answer, from| {
        let Some(at) = location(&String::from_utf8_lossy(answer), from.ip()) else { return };
        if seen.contains(&at) || seen.len() >= MOST {
            return;
        }
        seen.push(at.clone());
        let found = found.clone();
        tokio::spawn(async move {
            match dlna::look(&at).await {
                Ok(tv) => drop(found.send(tv).await),
                Err(e) => crate::log!("the TV at {at}: {e:#}"),
            }
        });
    })
    .await;
}

/// Where a device that answered describes itself. It has to be the device
/// itself: an answer can't send godl anywhere else.
fn location(answer: &str, from: IpAddr) -> Option<String> {
    let mut lines = answer.lines();
    if !lines.next()?.contains(" 200") {
        return None;
    }
    let at = lines.filter_map(|l| l.split_once(':')).find(|(k, _)| k.trim().eq_ignore_ascii_case("location"))?.1.trim();
    let url = url::Url::parse(at).ok()?;
    (url.scheme() == "http" && url.host_str()?.parse() == Ok(from)).then(|| url.to_string())
}

pub(super) async fn mdns(ours: Ipv4Addr, to: SocketAddrV4, found: mpsc::Sender<Tv>) {
    let Ok(s) = asker(ours).await else { return };
    let mut seen: Vec<String> = vec![];
    ask(&s, to, &[question(CAST_SERVICE)], |answer, from| {
        for tv in chromecasts(answer, from.ip()).unwrap_or_default() {
            if !seen.contains(&tv.id) && seen.len() < MOST {
                seen.push(tv.id.clone());
                let _ = found.try_send(tv);
            }
        }
    })
    .await;
}

/// A DNS question for who offers a service. Asked from a port other than
/// mDNS's own, it's answered to that port and not to everyone.
fn question(service: &str) -> Vec<u8> {
    let mut q = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in service.split('.') {
        q.push(part.len() as u8);
        q.extend(part.as_bytes());
    }
    // A pointer, on the internet, and "answer me alone".
    q.extend([0, 0, 12, 0x80, 1]);
    q
}

/// A DNS message being read.
struct Dns<'a> {
    all: &'a [u8],
    at: usize,
}

impl<'a> Dns<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let Some(got) = self.all.get(self.at..self.at + n) else { bail!("cut short") };
        self.at += n;
        Ok(got)
    }

    fn number(&mut self) -> Result<usize> {
        let b = self.take(2)?;
        Ok(usize::from(b[0]) << 8 | usize::from(b[1]))
    }

    /// A name, whose end may be somewhere before it.
    fn name(&mut self) -> Result<String> {
        let mut parts = vec![];
        let mut after = None;
        for _ in 0..64 {
            match self.take(1)?[0] {
                0 => {
                    self.at = after.unwrap_or(self.at);
                    return Ok(parts.join("."));
                }
                n if n >= 0xc0 => {
                    let to = usize::from(n & 0x3f) << 8 | usize::from(self.take(1)?[0]);
                    after.get_or_insert(self.at);
                    self.at = to;
                }
                n if n < 0x40 => parts.push(String::from_utf8_lossy(self.take(n.into())?).into_owned()),
                _ => bail!("no name"),
            }
        }
        bail!("a name without an end")
    }
}

/// The Chromecasts in an answer. Where they are goes by who sent it.
fn chromecasts(answer: &[u8], from: IpAddr) -> Result<Vec<Tv>> {
    let mut d = Dns { all: answer, at: 4 };
    let questions = d.number()?;
    let records = d.number()? + d.number()? + d.number()?;
    for _ in 0..questions {
        d.name()?;
        d.take(4)?;
    }
    let (mut ports, mut texts) = (HashMap::new(), HashMap::new());
    for _ in 0..records.min(200) {
        let name = d.name()?.to_lowercase();
        let kind = d.number()?;
        d.take(6)?;
        let len = d.number()?;
        let end = d.at + len;
        match kind {
            33 => {
                d.take(4)?;
                ports.insert(name, d.number()? as u16);
            }
            16 => {
                let mut said = HashMap::new();
                while d.at < end {
                    let n = d.take(1)?[0];
                    let pair = String::from_utf8_lossy(d.take(n.into())?).into_owned();
                    if let Some((k, v)) = pair.split_once('=') {
                        said.insert(k.to_lowercase(), v.to_string());
                    }
                }
                texts.insert(name, said);
            }
            _ => {}
        }
        d.at = end;
    }
    let of = |(name, said): (String, HashMap<String, String>)| {
        name.ends_with(&format!(".{CAST_SERVICE}")).then(|| {
            let get = |k: &str| said.get(k).filter(|v| !v.is_empty()).cloned();
            // Bit 0 is whether it has a picture.
            let picture = get("ca").and_then(|c| c.parse::<u64>().ok()).is_none_or(|c| c & 1 != 0);
            Tv {
                id: format!("cast:{}", get("id").unwrap_or_else(|| name.clone())),
                name: get("fn").or_else(|| get("md")).unwrap_or_else(|| "Chromecast".into()),
                model: get("md").unwrap_or_default(),
                sound_only: !picture,
                how: How::Cast(SocketAddr::new(from, ports.get(&name).copied().unwrap_or(8009))),
            }
        })
    };
    Ok(texts.into_iter().filter_map(of).collect())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn record(out: &mut Vec<u8>, name: &[u8], kind: u8, data: &[u8]) {
        out.extend(name);
        out.extend([0, kind, 0x80, 1, 0, 0, 0, 120, 0, data.len() as u8]);
        out.extend(data);
    }

    /// As a Chromecast answers, with its names pointing back to the first.
    pub fn answer(port: u16) -> Vec<u8> {
        let mut a = question(CAST_SERVICE);
        a[2] = 0x84;
        a[7] = 1;
        a[11] = 2;
        // The service's name is at 12; the instance's comes to be here.
        let instance = a.len() + 12;
        record(&mut a, &[0xc0, 12], 12, b"\x06abc-12\xc0\x0c");
        let to = [0xc0, instance as u8];
        let p = port.to_be_bytes();
        record(&mut a, &to, 33, &[0, 0, 0, 0, p[0], p[1], 0]);
        let mut text = vec![];
        for t in ["id=abc12", "md=Chromecast Ultra", "fn=Living room TV", "ca=4101"] {
            text.push(t.len() as u8);
            text.extend(t.as_bytes());
        }
        record(&mut a, &to, 16, &text);
        a
    }

    #[test]
    fn reads_what_a_chromecast_says() {
        let ip: IpAddr = "192.168.1.7".parse().unwrap();
        let tvs = chromecasts(&answer(8010), ip).unwrap();
        assert_eq!(tvs.len(), 1);
        let tv = &tvs[0];
        assert_eq!((tv.id.as_str(), tv.name.as_str(), tv.model.as_str()), ("cast:abc12", "Living room TV", "Chromecast Ultra"));
        assert!(!tv.sound_only && matches!(tv.how, How::Cast(a) if a == SocketAddr::new(ip, 8010)));
        // Cut off anywhere it's an error, or nothing, and never a panic.
        let whole = answer(8010);
        for n in 0..whole.len() {
            assert!(chromecasts(&whole[..n], ip).map_or(true, |t| t.is_empty()), "{n}");
        }
        // A name that points at itself.
        let mut loops = question(CAST_SERVICE)[..12].to_vec();
        loops.extend([0xc0, 12, 0, 12, 0, 1]);
        assert!(chromecasts(&loops, ip).is_err());
    }

    #[test]
    fn an_answer_only_speaks_for_its_sender() {
        let from: IpAddr = "192.168.1.9".parse().unwrap();
        let said = |to: &str| location(&format!("HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: {to}\r\n\r\n"), from);
        assert_eq!(said("http://192.168.1.9:9197/dmr").as_deref(), Some("http://192.168.1.9:9197/dmr"));
        for bad in ["http://192.168.1.1/", "http://example.com/", "https://192.168.1.9/", "file:///etc/passwd", ""] {
            assert_eq!(said(bad), None, "{bad}");
        }
        assert_eq!(location("NOTIFY * HTTP/1.1\r\nLocation: http://192.168.1.9/\r\n\r\n", from), None);
        for (ip, near) in [("10.0.0.4", true), ("172.20.1.1", true), ("169.254.3.4", true), ("8.8.8.8", false), ("::1", false)] {
            assert_eq!(nearby(ip.parse().unwrap()), near, "{ip}");
        }
    }
}
