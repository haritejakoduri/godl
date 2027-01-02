//! Sending files to the user's own Telegram through a bot of theirs. It
//! speaks Telegram's own protocol, as an app does: over the simple interface
//! for bots, no file could be larger than 50 MB.
//!
//! The token and the key it signs in with are as good as a password. No
//! message here may hold them.

use std::{
    collections::BTreeMap,
    fmt, io,
    net::SocketAddrV4,
    ops::ControlFlow,
    path::Path,
    pin::Pin,
    sync::Arc,
    task::{Context as Cx, Poll},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use grammers_client::{
    Client, InvocationError, SenderPool,
    message::InputMessage,
    peer::Peer,
    sender::{ConnectionParams, RetryContext, RetryPolicy, UpdatesConfiguration},
    update::Update,
};
use grammers_client::{media::Attribute, tl};
use grammers_session::{
    Session, SessionData,
    storages::MemorySession,
    types::{PeerAuth, PeerId, PeerInfo, PeerRef},
    updates::UpdatesLike,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncSeekExt, ReadBuf},
    sync::mpsc::Receiver,
};

use crate::{
    proxy::{self, Peers},
    version::VERSION,
};

/// Telegram takes no larger one from a bot: 4000 parts of 512 KiB.
pub const LARGEST: u64 = 4000 * 512 * 1024;
/// So many messages can be shown as one.
pub const TOGETHER: usize = 10;
/// A caption may be this long, in characters.
const CAPTION: usize = 1000;
/// For one question, and not for a file.
const ANSWER: Duration = Duration::from_secs(60);
/// It's told to wait longer than this only when something's wrong.
const LONGEST_WAIT: u32 = 15 * 60;

/// The bot, and where what it sends goes.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub api_id: i32,
    pub api_hash: String,
    pub token: String,
    /// Its name, without the @.
    pub bot: String,
    /// Which of Telegram's centres it belongs to, and the key it has with
    /// each, in hex. Signing in anew each time would soon be refused.
    dc: i32,
    keys: BTreeMap<i32, String>,
    pub chat: Option<Chat>,
    /// Another address for its centre, which tests listen at.
    #[serde(skip)]
    at: Option<SocketAddrV4>,
}

/// Where files are sent: a channel, a group, or the chat with the bot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    id: i64,
    hash: i64,
    pub name: String,
    /// It's the chat with the bot itself.
    pub own: bool,
}

impl Chat {
    fn peer(&self) -> Result<PeerRef> {
        let id = PeerId::from_bot_api_dialog_id(self.id).context("choose again where files go")?;
        Ok(PeerRef { id, auth: PeerAuth::from_hash(self.hash) })
    }
}

/// Why something didn't work, and what there's to do about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    pub why: String,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It may work later, by itself.
    Later,
    /// The bot has to sign in again.
    SignIn,
    /// Not before the user has done something.
    Never,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)
    }
}
impl std::error::Error for Trouble {}

/// What kind of trouble an error is. One that isn't Telegram's is the
/// user's to look at.
pub fn kind(e: &anyhow::Error) -> Kind {
    e.downcast_ref::<Trouble>().map_or(Kind::Never, |t| t.kind)
}

fn trouble(e: &InvocationError) -> Trouble {
    let of = |kind, why: &str| Trouble { why: why.into(), kind };
    let InvocationError::Rpc(r) = e else { return of(Kind::Later, "Telegram can’t be reached") };
    match r.name.as_str() {
        "ACCESS_TOKEN_INVALID" | "ACCESS_TOKEN_EXPIRED" | "BOT_TOKEN_INVALID" => {
            of(Kind::Never, "Telegram doesn’t know that bot token. Copy it again from @BotFather")
        }
        "API_ID_INVALID" | "API_ID_PUBLISHED_FLOOD" => {
            of(Kind::Never, "Telegram doesn’t know that API ID and hash. Copy both again from my.telegram.org")
        }
        "CHANNEL_PRIVATE"
        | "CHANNEL_INVALID"
        | "CHAT_ADMIN_REQUIRED"
        | "CHAT_WRITE_FORBIDDEN"
        | "CHAT_ID_INVALID"
        | "PEER_ID_INVALID"
        | "USER_IS_BLOCKED"
        | "INPUT_USER_DEACTIVATED"
        | "CHAT_SEND_MEDIA_FORBIDDEN"
        | "CHAT_RESTRICTED"
        | "CHAT_GUEST_SEND_FORBIDDEN" => {
            of(Kind::Never, "the bot can’t post there. Make it an admin of the channel that may post messages")
        }
        "FLOOD_WAIT" | "FLOOD_PREMIUM_WAIT" | "SLOWMODE_WAIT" => of(Kind::Later, "Telegram asks godl to wait a while"),
        _ if r.code == 401 => of(Kind::SignIn, "the bot was signed out"),
        _ if r.code >= 500 || r.code < 0 => of(Kind::Later, "Telegram has trouble of its own"),
        name => Trouble { why: format!("Telegram refused it ({name})"), kind: Kind::Never },
    }
}

fn said(e: InvocationError) -> anyhow::Error {
    crate::log!("telegram: {e}");
    trouble(&e).into()
}

/// An upload wraps Telegram's answer in an error of its own.
fn upload(e: io::Error) -> anyhow::Error {
    match e.get_ref().and_then(|e| e.downcast_ref::<InvocationError>()) {
        Some(i) => trouble(i).into(),
        None => anyhow::Error::from(e).context("reading the file"),
    }
}

/// Waits for what's posted to be there.
async fn there(posts: impl Future<Output = Result<(), InvocationError>>) -> Result<Result<(), InvocationError>> {
    Ok(match tokio::time::timeout(ANSWER * 20, posts).await {
        Err(_) => return Err(later("Telegram doesn’t answer")),
        // The answer to the first try got lost.
        Ok(Err(InvocationError::Rpc(r))) if r.name == "RANDOM_ID_DUPLICATE" => Ok(()),
        Ok(r) => r,
    })
}

fn later(why: &str) -> anyhow::Error {
    Trouble { why: why.into(), kind: Kind::Later }.into()
}

/// Waits as long as Telegram says, and gives a connection that broke some
/// more chances: a large file takes a while.
struct Patient;

impl RetryPolicy for Patient {
    fn should_retry(&self, c: &RetryContext) -> ControlFlow<(), Duration> {
        let failed = c.fail_count.get();
        let wait = match &c.error {
            InvocationError::Rpc(r) if r.code == 420 => r.value.filter(|s| *s <= LONGEST_WAIT && failed <= 30).map(|s| s + 1),
            InvocationError::Rpc(r) => (r.code >= 500 && failed <= 4).then_some(5 * failed),
            InvocationError::Io(_) | InvocationError::Transport(_) | InvocationError::Dropped(_) => (failed <= 5).then_some(1 << failed),
            _ => None,
        };
        let wait = wait.map(|s| Duration::from_secs(s.into()));
        wait.map_or(ControlFlow::Break(()), |w| ControlFlow::Continue(if cfg!(test) { w / 100 } else { w }))
    }
}

/// A connection to Telegram, for as long as it's kept.
pub struct Line {
    client: Client,
    session: Arc<MemorySession>,
    updates: Option<Receiver<UpdatesLike>>,
    runs: tokio::task::JoinHandle<()>,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.runs.abort();
    }
}

fn key(hexed: &str) -> Option<[u8; 256]> {
    hex::decode(hexed).ok()?.try_into().ok()
}

impl Account {
    /// What the user typed, which may have spaces around it.
    pub fn new(token: &str, api_id: &str, api_hash: &str) -> Result<Self> {
        let (token, hash) = (token.trim(), api_hash.trim().to_lowercase());
        let whole = token.split_once(':').is_some_and(|(n, s)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && s.len() >= 20);
        if !whole {
            bail!("a bot token looks like 123456789:AAF…, as @BotFather gives it");
        }
        let api_id = api_id.trim().parse().ok().filter(|n| *n > 0).context("the API ID is the number at my.telegram.org")?;
        if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("the API hash is the 32 letters and digits at my.telegram.org");
        }
        Ok(Self { api_id, api_hash: hash, token: token.into(), ..Default::default() })
    }

    fn session(&self) -> MemorySession {
        let mut data = SessionData::default();
        if data.dc_options.contains_key(&self.dc) {
            data.home_dc = self.dc;
        }
        for (dc, k) in &self.keys {
            if let Some(o) = data.dc_options.get_mut(dc) {
                o.auth_key = key(k);
            }
        }
        if let Some(at) = self.at {
            data.dc_options.values_mut().for_each(|o| o.ipv4 = at);
        }
        data.into()
    }

    /// Connects, and signs in unless it still is.
    pub async fn open(&mut self) -> Result<Line> {
        let proxy = if self.at.is_some() { None } else { proxy::current() };
        let proxy_url = match Peers::by(proxy.as_deref()) {
            Peers::Direct => None,
            Peers::Through(p) => Some(p.replacen("socks5h://", "socks5://", 1)),
            Peers::No => bail!("Telegram only goes through a SOCKS5 proxy, and the one in the settings isn’t"),
        };
        let session = Arc::new(self.session());
        let params = ConnectionParams {
            device_model: "godl".into(),
            system_version: std::env::consts::OS.into(),
            app_version: VERSION.into(),
            system_lang_code: "en".into(),
            lang_code: "en".into(),
            proxy_url,
            retry_policy: Box::new(Patient),
            ..Default::default()
        };
        let pool = SenderPool::with_configuration(session.clone(), self.api_id, params);
        let client = Client::new(pool.handle);
        let line = Line { client, session, updates: Some(pool.updates), runs: tokio::spawn(pool.runner.run()) };
        tokio::time::timeout(ANSWER, self.sign_in(&line)).await.map_err(|_| later("Telegram doesn’t answer"))??;
        Ok(line)
    }

    async fn sign_in(&mut self, line: &Line) -> Result<()> {
        if self.keys.is_empty() || !line.client.is_authorized().await.map_err(said)? {
            let bot = line.client.bot_sign_in(&self.token, &self.api_hash).await.map_err(said)?;
            self.bot = bot.username().unwrap_or_default().into();
        }
        // It isn't told of messages unless it knows itself.
        let id = self.token.split(':').next().and_then(|n| n.parse().ok()).unwrap_or_default();
        let me = PeerInfo::User { id, auth: Some(PeerAuth::from_hash(0)), bot: Some(true), is_self: Some(true) };
        line.session.cache_peer(me).await.context("keeping the bot")?;
        self.dc = line.session.home_dc_id()?;
        for dc in SessionData::default().dc_options.into_keys() {
            if let Some(k) = line.session.dc_option(dc)?.and_then(|o| o.auth_key) {
                self.keys.insert(dc, hex::encode(k));
            }
        }
        Ok(())
    }

    /// Has it sign in anew the next time.
    pub fn signed_out(&mut self) {
        self.keys.clear();
    }
}

/// What a code is compared by: people type it in many ways.
fn bare(code: &str) -> String {
    code.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect()
}

/// A code nobody guesses, without letters that look like others.
pub fn code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let c: String = rand::random::<[u8; 8]>().iter().map(|b| LETTERS[usize::from(*b) % LETTERS.len()] as char).collect();
    format!("{}-{}", &c[..4], &c[4..])
}

/// One file, and what's shown of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    /// What it's called there.
    pub name: String,
    pub caption: String,
    pub shows: Shows,
    /// A small JPEG.
    pub picture: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Shows {
    Video {
        seconds: f64,
        width: i32,
        height: i32,
        /// It can be watched before all of it is there.
        streams: bool,
    },
    Sound {
        seconds: f64,
        title: Option<String>,
        by: Option<String>,
    },
    /// Only its name.
    #[default]
    File,
}

/// A song that's with Telegram, and not in any chat yet.
#[derive(Clone)]
pub struct Kept {
    document: tl::enums::InputDocument,
    caption: String,
}

impl Kept {
    fn media(&self) -> tl::enums::InputMedia {
        let id = self.document.clone();
        let (video_cover, video_timestamp, ttl_seconds, query) = Default::default();
        tl::types::InputMediaDocument { spoiler: false, id, video_cover, video_timestamp, ttl_seconds, query }.into()
    }
}

/// Tells how much of a file was read.
struct Counted<F> {
    file: tokio::fs::File,
    read: u64,
    tell: F,
}

impl<F: Fn(u64) + Unpin> AsyncRead for Counted<F> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Cx<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.file).poll_read(cx, buf);
        let n = (buf.filled().len() - before) as u64;
        if n > 0 {
            self.read += n;
            (self.tell)(self.read);
        }
        r
    }
}

impl Line {
    /// Waits until somebody posts `code` where the bot can see it, which is
    /// where files go from then on.
    pub async fn wait_for(&mut self, code: &str) -> Result<Chat> {
        let updates = self.updates.take().context("it waits already")?;
        let stream = self.client.stream_updates(updates, UpdatesConfiguration::default()).await;
        let mut stream = stream.map_err(|_| later("Telegram can’t be reached"))?;
        loop {
            let Update::NewMessage(m) = stream.next().await.map_err(said)? else { continue };
            if m.outgoing() || bare(m.text()) != bare(code) {
                continue;
            }
            let peer = m.peer_ref().await.ok().flatten().unwrap_or_else(|| m.peer_id().to_ambient_ref());
            let own = matches!(m.peer(), Some(Peer::User(_)));
            let name = m.peer().and_then(Peer::name).unwrap_or_default().to_string();
            return Ok(Chat {
                id: peer.id.bot_api_dialog_id().context("nobody can be sent files there")?,
                hash: peer.auth.hash(),
                name,
                own,
            });
        }
    }

    pub async fn say(&self, to: &Chat, text: &str) -> Result<()> {
        self.post(to, InputMessage::new().text(text)).await
    }

    async fn post(&self, to: &Chat, m: InputMessage) -> Result<()> {
        let to = to.peer()?;
        there(async { self.client.send_message(to, m).await.map(|_| ()) }).await?.map_err(said)
    }

    /// What an album is called, with its cover if Telegram takes that.
    pub async fn head(&self, to: &Chat, text: &str, cover: Option<&[u8]>) -> Result<()> {
        let Some(jpeg) = cover else { return self.say(to, text).await };
        let sent = self.client.upload_stream(&mut &jpeg[..], jpeg.len(), "cover.jpg".into()).await.map_err(upload)?;
        let (m, peer) = (InputMessage::new().text(text).photo(sent), to.peer()?);
        match there(async { self.client.send_message(peer, m).await.map(|_| ()) }).await? {
            Err(InvocationError::Rpc(r)) if r.code == 400 && ["PHOTO", "IMAGE", "MEDIA"].iter().any(|w| r.name.contains(w)) => {
                crate::log!("telegram: a cover was refused: {}", r.name);
                self.say(to, text).await
            }
            r => r.map_err(said),
        }
    }

    /// Hands over a file without posting it yet.
    pub async fn keep(&self, to: &Chat, file: &Path, p: Piece, tell: impl Fn(u64) + Unpin) -> Result<Kept> {
        let caption = p.caption.chars().take(CAPTION).collect();
        let media = self.hand_over(file, &p, tell).await?;
        let ask = tl::functions::messages::UploadMedia { business_connection_id: None, peer: to.peer()?.into(), media };
        let got = tokio::time::timeout(ANSWER * 20, self.client.invoke(&ask)).await;
        let tl::enums::MessageMedia::Document(tl::types::MessageMediaDocument { document: Some(tl::enums::Document::Document(d)), .. }) =
            got.map_err(|_| later("Telegram doesn’t answer"))?.map_err(said)?
        else {
            bail!("Telegram didn’t take {}", p.name);
        };
        let document = tl::types::InputDocument { id: d.id, access_hash: d.access_hash, file_reference: d.file_reference }.into();
        Ok(Kept { document, caption })
    }

    /// Posts those as one block, `TOGETHER` at most.
    pub async fn together(&self, to: &Chat, all: &[Kept]) -> Result<()> {
        if all.len() > 1 {
            let one = |k: &Kept| {
                let (random_id, message) = (rand::random(), k.caption.clone());
                tl::types::InputSingleMedia { media: k.media(), random_id, message, entities: None }.into()
            };
            let ask = tl::functions::messages::SendMultiMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer: to.peer()?.into(),
                reply_to: None,
                multi_media: all.iter().map(one).collect(),
                schedule_date: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
            };
            match there(async { self.client.invoke(&ask).await.map(|_| ()) }).await? {
                // Some kinds of files don't go together. They still go.
                Err(InvocationError::Rpc(r)) if r.code == 400 && r.name.contains("MEDIA") => {
                    crate::log!("telegram: not as one block: {}", r.name);
                }
                r => return r.map_err(said),
            }
        }
        for k in all {
            self.post(to, InputMessage::new().text(&k.caption).media(k.media())).await?;
        }
        Ok(())
    }

    /// Sends one file. `tell` hears how much of it is on its way.
    pub async fn send(&self, to: &Chat, file: &Path, p: Piece, tell: impl Fn(u64) + Unpin) -> Result<()> {
        let media = self.hand_over(file, &p, tell).await?;
        self.post(to, InputMessage::new().text(p.caption.chars().take(CAPTION).collect::<String>()).media(media)).await
    }

    async fn hand_over(&self, file: &Path, p: &Piece, tell: impl Fn(u64) + Unpin) -> Result<tl::enums::InputMedia> {
        let mut f = tokio::fs::File::open(file).await.with_context(|| format!("opening {}", file.display()))?;
        let size = f.seek(io::SeekFrom::End(0)).await?;
        f.rewind().await?;
        if size > LARGEST {
            bail!("{} is larger than the 2 GB Telegram takes", p.name);
        }
        let mut f = Counted { file: f, read: 0, tell };
        let sent = self.client.upload_stream(&mut f, size as usize, p.name.clone()).await.map_err(upload)?;
        let thumb = match &p.picture {
            Some(jpeg) => Some(self.client.upload_stream(&mut &jpeg[..], jpeg.len(), "cover.jpg".into()).await.map_err(upload)?.raw),
            None => None,
        };
        let time = |s: f64| Duration::try_from_secs_f64(s).unwrap_or_default().min(Duration::from_secs(1 << 30));
        let mut attributes = vec![Attribute::FileName(p.name.clone()).into()];
        match p.shows.clone() {
            Shows::Video { seconds, width, height, streams } => attributes.push(
                Attribute::Video { round_message: false, supports_streaming: streams, duration: time(seconds), w: width, h: height }.into(),
            ),
            Shows::Sound { seconds, title, by } => {
                attributes.push(Attribute::Audio { duration: time(seconds), title, performer: by }.into());
            }
            Shows::File => {}
        }
        Ok(tl::types::InputMediaUploadedDocument {
            nosound_video: false,
            force_file: p.shows == Shows::File,
            spoiler: false,
            file: sent.raw,
            thumb,
            mime_type: mime_guess::from_path(&p.name).first_or_octet_stream().essence_str().into(),
            attributes,
            stickers: None,
            ttl_seconds: None,
            video_cover: None,
            video_timestamp: None,
        }
        .into())
    }

    /// Ends the bot's session at Telegram, so that its key is of no use.
    pub async fn sign_out(&self) {
        let _ = tokio::time::timeout(ANSWER / 6, self.client.invoke(&tl::functions::auth::LogOut {})).await;
    }
}

#[cfg(test)]
pub mod fake;
#[cfg(test)]
mod tests;
