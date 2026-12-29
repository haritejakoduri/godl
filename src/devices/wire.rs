//! What two godls say to each other, inside TLS: small messages as JSON,
//! each after its length, and a file's bytes as they are.

use std::{io, net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use super::identity::{Identity, Print};

pub const CONNECT: Duration = Duration::from_secs(5);
pub const HANDSHAKE: Duration = Duration::from_secs(10);
/// Without a word for this long, the other one's gone.
pub const QUIET: Duration = Duration::from_secs(60);
const LARGEST: usize = 64 << 10;

/// Who's speaking, as they'd be shown. Nothing here is proof of anything.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Me {
    pub name: String,
    /// "phone", "tablet" or "computer".
    pub kind: String,
    /// "Windows", "Android"…
    pub os: String,
    /// Where it answers.
    pub port: u16,
}

impl Me {
    /// As far as it can be shown.
    pub fn tidy(mut self) -> Self {
        let short = |s: &str| s.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_string();
        self.name = Some(short(&self.name)).filter(|n| !n.is_empty()).unwrap_or_else(|| "A device".into());
        self.os = short(&self.os);
        if !["phone", "tablet"].contains(&&self.kind[..]) {
            self.kind = "computer".into();
        }
        self
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum Say {
    /// May we be connected? With what holds the asker to its number.
    Pair {
        me: Me,
        commit: String,
    },
    /// The answerer's part of the number.
    Part {
        me: Me,
        nonce: String,
    },
    /// The asker's, which has to fit `commit`.
    Reveal {
        nonce: String,
    },
    /// Whether whoever's there says that both show the same number.
    Same {
        yes: bool,
    },
    /// The first word between two that are connected, both ways.
    Hello {
        me: Me,
    },
    /// We're not connected, or no longer.
    Stranger,
    Bye,
    /// A file, or a folder of `count`.
    Offer {
        id: String,
        name: String,
        folder: bool,
        count: usize,
        size: u64,
    },
    /// A link to download over there.
    Link {
        id: String,
        url: String,
        title: String,
        video: bool,
    },
    /// The next file of what's offered, with "/" between folders.
    File {
        path: String,
        size: u64,
    },
    /// From where on it's wanted. The bytes follow.
    From {
        at: u64,
    },
    /// What all of the file comes to.
    Sum {
        sha256: String,
    },
    /// It didn't come to that: once more, from the start.
    Again,
    /// That was all of it.
    All,
    /// It won't be coming after all.
    Drop {
        id: String,
    },
    Ok,
    /// It's been here before.
    Have,
    No {
        why: String,
    },
}

pub trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}

/// A connection to a godl that has proved to be `who`.
pub struct Line {
    pub io: Box<dyn Pipe>,
    pub who: Print,
    pub ip: IpAddr,
}

impl Line {
    pub async fn call(id: &Identity, addr: &str, who: Option<Print>) -> Result<Self> {
        let sock = timeout(CONNECT, TcpStream::connect(addr)).await??;
        let ip = home(sock.peer_addr()?.ip())?;
        let _ = sock.set_nodelay(true);
        let tls = tokio_rustls::TlsConnector::from(id.client(who)?);
        let io = timeout(HANDSHAKE, tls.connect(ServerName::try_from("godl")?, sock)).await??;
        let who = io.get_ref().1.peer_certificates().and_then(|c| c.first()).map(Print::of).context("no certificate")?;
        Ok(Self { io: Box::new(io), who, ip })
    }

    pub async fn answer(tls: Arc<rustls::ServerConfig>, sock: TcpStream) -> Result<Self> {
        let ip = home(sock.peer_addr()?.ip())?;
        let _ = sock.set_nodelay(true);
        let io = timeout(HANDSHAKE, tokio_rustls::TlsAcceptor::from(tls).accept(sock)).await??;
        let who = io.get_ref().1.peer_certificates().and_then(|c| c.first()).map(Print::of).context("no certificate")?;
        Ok(Self { io: Box::new(io), who, ip })
    }

    pub async fn say(&mut self, s: &Say) -> Result<()> {
        say_to(&mut self.io, s).await
    }

    pub async fn hear(&mut self) -> Result<Say> {
        self.hear_within(QUIET).await
    }

    pub async fn hear_within(&mut self, wait: Duration) -> Result<Say> {
        hear_from(&mut self.io, wait).await
    }

    /// Lets what was said last arrive before it's cut.
    pub async fn close(mut self) {
        let _ = timeout(HANDSHAKE, self.io.shutdown()).await;
    }
}

pub async fn say_to(io: &mut (impl AsyncWrite + Unpin), s: &Say) -> Result<()> {
    let data = serde_json::to_vec(s)?;
    if data.len() > LARGEST {
        bail!("too long a message");
    }
    let all = [&(data.len() as u32).to_be_bytes()[..], &data].concat();
    let send = async {
        io.write_all(&all).await?;
        io.flush().await
    };
    Ok(timeout(QUIET, send).await.map_err(|_| quiet())??)
}

pub async fn hear_from(io: &mut (impl AsyncRead + Unpin), wait: Duration) -> Result<Say> {
    let read = async {
        let n = io.read_u32().await? as usize;
        if n > LARGEST {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too long a message"));
        }
        let mut data = vec![0; n];
        io.read_exact(&mut data).await?;
        Ok(data)
    };
    let data = timeout(wait, read).await.map_err(|_| quiet())??;
    Ok(serde_json::from_slice(&data)?)
}

/// Whether it's the connection that failed, and not what was said on it.
pub fn is_cut(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<io::Error>() || c.is::<tokio::time::error::Elapsed>())
}

pub fn quiet() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "no word from the other one")
}

/// Whether an address is one of a home network's, or of a private one laid
/// over the internet. godl has no business with any other here.
pub fn home(ip: IpAddr) -> Result<IpAddr> {
    let ip = ip.to_canonical();
    let fine = match ip {
        IpAddr::V4(a) => {
            let shared = a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64;
            a.is_loopback() || a.is_private() || a.is_link_local() || shared
        }
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
    };
    if !fine {
        bail!("{ip} isn’t on your own network");
    }
    Ok(ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_networks() {
        for (ip, fine) in [
            ("192.168.1.4", true),
            ("10.0.0.1", true),
            ("169.254.3.4", true),
            ("100.101.1.1", true),
            ("::1", true),
            ("fd00::1", true),
            ("::ffff:192.168.1.4", true),
            ("8.8.8.8", false),
            ("100.128.0.1", false),
            ("172.32.0.1", false),
            ("2001:db8::1", false),
        ] {
            assert_eq!(home(ip.parse().unwrap()).is_ok(), fine, "{ip}");
        }
    }

    #[test]
    fn what_a_stranger_says_of_itself_is_kept_short() {
        let me = Me { name: format!("\u{7}{}", "x".repeat(500)), kind: "<b>".into(), ..Default::default() }.tidy();
        assert_eq!((me.name.len(), &me.kind[..]), (60, "computer"));
        assert_eq!(Me::default().tidy().name, "A device");
    }
}
