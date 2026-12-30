//! Whether Tailscale runs on this computer, and what it calls it. godl only
//! ever asks: it neither changes Tailscale's settings nor talks to anyone
//! but the program on this machine.

use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{paths, webui::media::command};

const TIMEOUT: Duration = Duration::from_secs(5);
/// How soon it's asked again when somebody uses a name it hasn't given.
const ASK_AGAIN: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not here, as far as godl can tell.
    #[default]
    Missing,
    /// Switched off, or still starting.
    Off,
    /// Nobody has signed in yet.
    SignIn,
    On,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Found {
    pub state: State,
    /// What this computer is called by the others, such as
    /// "desk.tail1234.ts.net", or empty.
    pub name: String,
    pub ip: String,
    /// The phones and tablets that are in the same network.
    pub phones: Vec<String>,
}

/// What "tailscale status --json" says, as far as it's of use here.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Status {
    backend_state: String,
    #[serde(rename = "Self")]
    me: Option<Node>,
    peer: Option<BTreeMap<String, Node>>,
    current_tailnet: Option<Tailnet>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Node {
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "OS")]
    os: String,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Vec<String>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Tailnet {
    #[serde(rename = "MagicDNSEnabled")]
    names: bool,
}

fn read(json: &[u8]) -> Option<Found> {
    let s: Status = serde_json::from_slice(json).ok()?;
    let state = match s.backend_state.as_str() {
        "Running" => State::On,
        "NeedsLogin" | "NeedsMachineAuth" => State::SignIn,
        _ => State::Off,
    };
    let me = s.me.unwrap_or_default();
    let ip = me.ips.iter().flatten().find(|ip| ip.parse().is_ok_and(is_tailscales)).cloned().unwrap_or_default();
    // Its names may be switched off for the whole network.
    let name = me.dns_name.trim_end_matches('.').to_lowercase();
    let named = is_name(&name) && s.current_tailnet.is_none_or(|t| t.names);
    let phone = |n: &&Node| ["android", "ios"].iter().any(|os| n.os.eq_ignore_ascii_case(os));
    let title = |n: &Node| n.host_name.chars().filter(|c| !c.is_control()).take(60).collect::<String>();
    let phones = s.peer.iter().flat_map(|p| p.values()).filter(phone).map(title).filter(|n| !n.is_empty()).take(10).collect();
    Some(Found { state, name: if named { name } else { String::new() }, ip, phones })
}

/// Whether it's a name that Tailscale gives out, and nothing else besides.
fn is_name(name: &str) -> bool {
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    name.strip_suffix(".ts.net").is_some_and(|n| n.split('.').count() >= 2 && n.split('.').all(word))
}

/// Tailscale's addresses are all in 100.64.0.0/10.
fn is_tailscales(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && b & 0b1100_0000 == 64
}

/// Its address, if the program can't be asked. Mobile networks use the same
/// addresses, so the connection has to be called something like it.
fn by_interface() -> Option<String> {
    let its = |name: &str| {
        let name = name.to_lowercase();
        name.contains("tailscale") || (cfg!(target_os = "macos") && name.starts_with("utun"))
    };
    let all = if_addrs::get_if_addrs().unwrap_or_default().into_iter().filter(|i| its(&i.name));
    all.filter_map(|i| if let std::net::IpAddr::V4(ip) = i.ip() { Some(ip) } else { None })
        .find(|ip| is_tailscales(*ip))
        .map(|ip| ip.to_string())
}

/// Where its program is. A daemon started from the desktop has a shorter
/// PATH than a terminal.
fn program() -> Option<PathBuf> {
    let usual: &[&str] = if cfg!(windows) {
        &[r"C:\Program Files\Tailscale\tailscale.exe"]
    } else if cfg!(target_os = "macos") {
        &["/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]
    } else {
        &["/usr/bin/tailscale", "/usr/sbin/tailscale", "/usr/local/bin/tailscale", "/snap/bin/tailscale"]
    };
    let on_path = || paths::look_path(if cfg!(windows) { "tailscale.exe" } else { "tailscale" });
    usual.iter().map(PathBuf::from).find(|p| p.is_file()).or_else(on_path)
}

async fn status(exe: &Path) -> Option<Found> {
    let mut c = command(exe, vec!["status".into(), "--json".into()]);
    // The one in the Mac's app is its window otherwise.
    c.env("TAILSCALE_BE_CLI", "1");
    let out = tokio::time::timeout(TIMEOUT, c.output()).await.ok()?.ok()?;
    // It fails if it's off, and says so all the same.
    read(&out.stdout)
}

/// Looks now.
pub async fn look() -> Found {
    // A phone's app can't ask another one.
    let exe = if paths::on_phone() { None } else { program() };
    let said = match &exe {
        Some(exe) => status(exe).await,
        None => None,
    };
    let found = said.unwrap_or_else(|| match by_interface() {
        Some(ip) => Found { state: State::On, ip, ..Default::default() },
        None => Found { state: if exe.is_some() { State::Off } else { State::Missing }, ..Default::default() },
    });
    ME.lock().unwrap().name.clone_from(&found.name);
    found
}

#[derive(Default)]
struct Me {
    name: String,
    asked: Option<Instant>,
}

static ME: Mutex<Me> = Mutex::new(Me { name: String::new(), asked: None });

/// Whether `host`, with or without a port, is this computer's own name in the
/// user's Tailscale network. Only Tailscale says where that leads to, so
/// unlike other names no website can have it lead here. Any other name that
/// it gives out is somebody else's.
pub async fn is_me(host: &str) -> bool {
    let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(name, _)| name);
    let name = name.trim_end_matches('.').to_lowercase();
    if !is_name(&name) {
        return false;
    }
    {
        let mut me = ME.lock().unwrap();
        if me.name == name {
            return true;
        }
        // It may have been started after godl, or been renamed.
        if me.asked.is_some_and(|at| at.elapsed() < ASK_AGAIN) {
            return false;
        }
        me.asked = Some(Instant::now());
    }
    look().await.name == name
}

#[cfg(test)]
pub fn call_me(name: &str) {
    *ME.lock().unwrap() = Me { name: name.into(), asked: Some(Instant::now()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{"Version":"1.90","BackendState":"Running","AuthURL":"","TailscaleIPs":["100.101.102.103"],
        "Self":{"HostName":"Desk","DNSName":"Desk.tail1234.ts.net.","OS":"linux","TailscaleIPs":["fd7a::1","100.101.102.103"],"Online":true},
        "MagicDNSSuffix":"tail1234.ts.net","CurrentTailnet":{"Name":"me","MagicDNSSuffix":"tail1234.ts.net","MagicDNSEnabled":true},
        "Peer":{"a":{"HostName":"Pixel","OS":"android","Online":false},"b":{"HostName":"NAS","OS":"linux"},"c":{"HostName":"iPhone","OS":"iOS"}}}"#;

    #[test]
    fn reads_what_it_says() {
        let f = read(STATUS.as_bytes()).unwrap();
        assert_eq!((f.state, f.name.as_str(), f.ip.as_str()), (State::On, "desk.tail1234.ts.net", "100.101.102.103"));
        assert_eq!(f.phones, ["Pixel", "iPhone"]);
        let without = STATUS.replace(r#""MagicDNSEnabled":true"#, r#""MagicDNSEnabled":false"#);
        assert_eq!(read(without.as_bytes()).unwrap().name, "");
        // As it is before anyone signs in.
        let f = read(br#"{"BackendState":"NeedsLogin","TailscaleIPs":null,"Self":{"TailscaleIPs":null,"DNSName":""},"Peer":null,"CurrentTailnet":null}"#);
        assert_eq!(f.unwrap(), Found { state: State::SignIn, ..Default::default() });
        assert_eq!(read(br#"{"BackendState":"Stopped"}"#).unwrap().state, State::Off);
        assert!(read(b"failed to connect to local tailscaled").is_none());
    }

    #[test]
    fn knows_its_own_addresses() {
        for (ip, its) in
            [("100.64.0.1", true), ("100.127.255.254", true), ("100.128.0.1", false), ("100.63.0.1", false), ("10.64.0.1", false)]
        {
            assert_eq!(is_tailscales(ip.parse().unwrap()), its, "{ip}");
        }
        for (name, is) in [
            ("desk.tail1234.ts.net", true),
            ("desk.my-net.ts.net", true),
            ("ts.net", false),
            ("desk.ts.net", false),
            ("desk.tail1234.ts.net.evil.test", false),
            ("a b.tail1234.ts.net", false),
            (".tail1234.ts.net", false),
        ] {
            assert_eq!(is_name(name), is, "{name}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn asks_the_program() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let exe = t.path().join("tailscale");
        std::fs::write(&exe, format!("#!/bin/sh\n[ \"$*\" = 'status --json' ] || exit 9\ncat <<'END'\n{STATUS}\nEND\nexit 1\n")).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(status(&exe).await.unwrap().state, State::On);
        assert!(status(&t.path().join("none")).await.is_none());
    }
}
