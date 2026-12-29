//! Finding each other on the home network: each says who it is now and
//! then, and asks who else is there. What's heard is a hint of where to
//! call, and no more: who answers there has to prove itself.
//!
//! A phone doesn't hear what's said to everyone while it saves power. It
//! hears the answers to its own questions, though, and those tell the
//! others where it is.

use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tokio::net::UdpSocket;

use super::{Devices, identity::Print, wire::Me};
use crate::paths;

/// Within the range set aside for a site's own use.
const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 87, 88);
const PORT: u16 = 8788;
pub const EVERY: Duration = Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
pub struct Notice {
    pub godl: u32,
    pub id: String,
    #[serde(flatten)]
    pub me: Me,
    /// Whether an answer is wanted.
    pub ask: bool,
}

fn open() -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_nonblocking(true)?;
    s.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT).into())?;
    UdpSocket::from_std(s.into())
}

fn own_addresses() -> Vec<Ipv4Addr> {
    let all = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|i| !i.is_loopback());
    all.filter_map(|i| if let IpAddr::V4(a) = i.ip() { Some(a) } else { None }).collect()
}

/// More errors than this in a row aren't about what was sent.
const MOST_ERRORS: u32 = 20;

/// Runs until the task is ended.
pub async fn run(d: Arc<Devices>) {
    loop {
        match open() {
            Ok(u) => find(&d, u).await,
            Err(e) => {
                crate::log!("finding devices nearby: {e}");
                d.woken.notified().await;
            }
        }
    }
}

/// Goes on until the socket has to be opened anew.
async fn find(d: &Devices, udp: UdpSocket) {
    let mut joined = HashSet::new();
    let mut tick = tokio::time::interval(EVERY);
    let mut buf = vec![0; 2048];
    let mut first = true;
    let mut errors = 0;
    loop {
        let ask = tokio::select! {
            _ = tick.tick() => std::mem::take(&mut first) || paths::on_phone(),
            _ = d.look.notified() => true,
            _ = d.woken.notified() => return,
            got = udp.recv_from(&mut buf) => {
                match got {
                    Ok((n, from)) => {
                        errors = 0;
                        if let Some(answer) = d.heard(&buf[..n], from) {
                            let _ = udp.send_to(&answer, from).await;
                        }
                    }
                    // Windows says here that an earlier one didn't arrive.
                    Err(_) => {
                        errors += 1;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        if errors > MOST_ERRORS {
                            return tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                    }
                }
                continue;
            }
        };
        let said = d.notice(ask);
        // The networks it's on may have changed.
        let own = own_addresses();
        joined.retain(|a| own.contains(a));
        for a in own {
            if !joined.contains(&a) && udp.join_multicast_v4(GROUP, a).is_ok() {
                joined.insert(a);
            }
            if SockRef::from(&udp).set_multicast_if_v4(&a).is_ok() {
                let _ = udp.send_to(&said, (GROUP, PORT)).await;
            }
        }
    }
}

impl Devices {
    pub(super) fn notice(&self, ask: bool) -> Vec<u8> {
        serde_json::to_vec(&Notice { godl: 1, id: self.id.print.to_string(), me: self.me(), ask }).unwrap_or_default()
    }

    /// Takes note of who that was, and returns the answer if one is wanted.
    pub(super) fn heard(&self, data: &[u8], from: SocketAddr) -> Option<Vec<u8>> {
        let n: Notice = serde_json::from_slice(data).ok()?;
        let who = Print::parse(&n.id).filter(|p| *p != self.id.print && n.godl == 1 && n.me.port > 0)?;
        super::wire::home(from.ip()).ok()?;
        self.seen(who, n.me.tidy(), from.ip());
        n.ask.then(|| self.notice(false))
    }
}
