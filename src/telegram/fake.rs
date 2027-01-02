//! A stand-in for Telegram, which speaks its real protocol: what it's sent
//! is decrypted, its parts put together and its messages kept for the tests.

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddrV4,
    sync::{Arc, Mutex},
};

use flate2::read::GzDecoder;
use grammers_client::tl::{Cursor, Deserializable, Identifiable, Serializable, enums, functions as f, types as t};
use grammers_crypto::{AuthKey, decrypt_data_v2, encrypt_data_v2, get_padding_data_v2};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::broadcast,
};

use super::{Account, SessionData};

pub const TOKEN: &str = "123456789:AAF-abcdefghijklmnopqrstuvwxyz12345";
pub const HASH: &str = "0123456789abcdef0123456789abcdef";
pub const CHANNEL: i64 = 1234567;
/// What is needed to post there, which only Telegram itself can tell.
pub const PASS: i64 = 987654321;

/// One message as it arrived.
#[derive(Clone, Debug, Default)]
pub struct Sent {
    pub chat: i64,
    pub pass: i64,
    pub text: String,
    pub file: Option<t::InputMediaUploadedDocument>,
    pub name: String,
    pub bytes: Vec<u8>,
    pub picture: Vec<u8>,
    /// Those that came as one block have the same number, and 0 is none.
    pub block: usize,
}

#[derive(Default)]
pub struct Seen {
    signed_in: bool,
    pub sign_ins: usize,
    parts: HashMap<i64, BTreeMap<i32, Vec<u8>>>,
    pub sent: Vec<Sent>,
    /// What was handed over, and isn't in any chat yet.
    kept: Vec<Sent>,
    blocks: usize,
    /// What the next requests of a kind get for an answer: "post",
    /// "block", "part" or "sign in", and an error. With 0 it's let through.
    pub errors: Vec<(&'static str, i32, &'static str)>,
    /// How many parts came at all.
    pub got: usize,
    /// Parts after so many aren't answered.
    pub stuck_after: Option<usize>,
}

pub struct Fake {
    pub at: SocketAddrV4,
    pub seen: Arc<Mutex<Seen>>,
    tell: broadcast::Sender<Vec<u8>>,
    runs: tokio::task::JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.runs.abort();
    }
}

fn secret() -> [u8; 256] {
    std::array::from_fn(|i| (i * 7 + 3) as u8)
}

/// The library only has a client's half of the encryption. The server's is
/// the same with the key moved by eight bytes.
fn moved(by: isize) -> AuthKey {
    let k = secret();
    AuthKey::from_bytes(std::array::from_fn(|i| k.get((i as isize + by) as usize).copied().unwrap_or_default()))
}

type Put<'a> = &'a dyn Fn(&mut Vec<u8>);

fn raw(parts: &[Put]) -> Vec<u8> {
    let mut out = vec![];
    parts.iter().for_each(|p| p(&mut out));
    out
}

fn put(out: &mut Vec<u8>, v: impl Serializable) {
    v.serialize(&mut |b: &[u8]| out.extend_from_slice(b));
}

fn bot() -> Vec<u8> {
    raw(&[&|o| {
        put(o, t::User::CONSTRUCTOR_ID);
        put(o, 1u32 | 1 << 1 | 1 << 3 | 1 << 10 | 1 << 14);
        put(o, 0u32);
        put(o, 123456789i64);
        put(o, 5i64);
        put(o, "Godl".to_string());
        put(o, "my_godl_bot".to_string());
        put(o, 1i32);
    }])
}

fn channel() -> Vec<u8> {
    raw(&[&|o| {
        put(o, t::Channel::CONSTRUCTOR_ID);
        put(o, 1u32 << 5 | 1 << 13);
        put(o, 0u32);
        put(o, CHANNEL);
        put(o, PASS);
        put(o, "My videos".to_string());
        put(o, enums::ChatPhoto::Empty);
        put(o, 1i32);
    }])
}

fn updates(update: Option<Vec<u8>>) -> Vec<u8> {
    raw(&[&|o| {
        put(o, t::Updates::CONSTRUCTOR_ID);
        put(o, 0x1cb5c415u32);
        put(o, update.is_some() as i32);
        o.extend(update.iter().flatten());
        put(o, 0x1cb5c415u32);
        put(o, 0i32);
        put(o, 0x1cb5c415u32);
        put(o, 1i32);
        o.extend(channel());
        put(o, 1i32);
        put(o, 0i32);
    }])
}

fn error(code: i32, name: &str) -> Vec<u8> {
    raw(&[&|o| {
        put(o, 0x2144ca19u32);
        put(o, code);
        put(o, name.to_string());
    }])
}

/// Nothing in it matters, so that it may all be naught.
fn config() -> Vec<u8> {
    raw(&[&|o| {
        put(o, t::Config::CONSTRUCTOR_ID);
        put(o, 0u32);
        put(o, 1i32);
        put(o, 2i32);
        put(o, false);
        put(o, 2i32);
        put(o, 0x1cb5c415u32);
        put(o, 0i32);
        put(o, String::new());
        (0..21).for_each(|_| put(o, 0i32));
        put(o, String::new());
        (0..3).for_each(|_| put(o, 0i32));
    }])
}

impl Seen {
    fn refused(&mut self, what: &str) -> Option<Vec<u8>> {
        let at = self.errors.iter().position(|e| e.0 == what)?;
        let (_, code, name) = self.errors.remove(at);
        if code == 0 {
            return None;
        }
        self.signed_in &= code != 401;
        Some(error(code, name))
    }

    fn take(&mut self, file: &enums::InputFile) -> (String, Vec<u8>) {
        let (id, name) = match file {
            enums::InputFile::File(f) => (f.id, &f.name),
            enums::InputFile::Big(f) => (f.id, &f.name),
            _ => panic!("no such file"),
        };
        (name.clone(), self.parts.remove(&id).unwrap_or_default().into_values().flatten().collect())
    }

    /// The answer, or nothing at all.
    fn answer(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        let c = &mut Cursor::from_slice(body);
        let yes = true.to_bytes();
        let signed_out = || Some(error(401, "AUTH_KEY_UNREGISTERED"));
        let (chat, text, media) = match u32::deserialize(c).unwrap() {
            f::InvokeWithLayer::<f::help::GetConfig>::CONSTRUCTOR_ID => return Some(config()),
            f::auth::ImportBotAuthorization::CONSTRUCTOR_ID => {
                let a = f::auth::ImportBotAuthorization::deserialize(c).unwrap();
                if let Some(no) = self.refused("sign in") {
                    return Some(no);
                }
                if a.bot_auth_token != TOKEN {
                    return Some(error(400, "ACCESS_TOKEN_INVALID"));
                }
                (self.signed_in, self.sign_ins) = (true, self.sign_ins + 1);
                return Some(raw(&[&|o| {
                    put(o, t::auth::Authorization::CONSTRUCTOR_ID);
                    put(o, 0u32);
                    o.extend(bot());
                }]));
            }
            _ if !self.signed_in => return signed_out(),
            f::updates::GetState::CONSTRUCTOR_ID => {
                let now = t::updates::State { pts: 1, qts: 0, date: 1, seq: 0, unread_count: 0 };
                return Some(enums::updates::State::State(now).to_bytes());
            }
            f::auth::LogOut::CONSTRUCTOR_ID => {
                self.signed_in = false;
                return Some(enums::auth::LoggedOut::Out(t::auth::LoggedOut { future_auth_token: None }).to_bytes());
            }
            f::upload::SaveFilePart::CONSTRUCTOR_ID => {
                let p = f::upload::SaveFilePart::deserialize(c).unwrap();
                return self.part(p.file_id, p.file_part, p.bytes, yes);
            }
            f::upload::SaveBigFilePart::CONSTRUCTOR_ID => {
                let p = f::upload::SaveBigFilePart::deserialize(c).unwrap();
                return self.part(p.file_id, p.file_part, p.bytes, yes);
            }
            f::messages::SendMessage::CONSTRUCTOR_ID => {
                let m = f::messages::SendMessage::deserialize(c).unwrap();
                (m.peer, m.message, None)
            }
            f::messages::SendMedia::CONSTRUCTOR_ID => {
                let m = f::messages::SendMedia::deserialize(c).unwrap();
                (m.peer, m.message, Some(m.media))
            }
            f::messages::UploadMedia::CONSTRUCTOR_ID => {
                let m = f::messages::UploadMedia::deserialize(c).unwrap();
                let one = self.opened(m.media);
                self.kept.push(one);
                let d = t::Document {
                    id: self.kept.len() as i64,
                    access_hash: PASS,
                    file_reference: vec![7; 20],
                    date: 1,
                    mime_type: "audio/ogg".into(),
                    size: 1,
                    thumbs: None,
                    video_thumbs: None,
                    dc_id: 2,
                    attributes: vec![],
                };
                let m = t::MessageMediaDocument {
                    nopremium: false,
                    spoiler: false,
                    video: false,
                    round: false,
                    voice: false,
                    document: Some(d.into()),
                    alt_documents: None,
                    video_cover: None,
                    video_timestamp: None,
                    ttl_seconds: None,
                };
                return Some(enums::MessageMedia::Document(m).to_bytes());
            }
            f::messages::SendMultiMedia::CONSTRUCTOR_ID => {
                let m = f::messages::SendMultiMedia::deserialize(c).unwrap();
                if let Some(no) = self.refused("block") {
                    return Some(no);
                }
                assert!((2..=10).contains(&m.multi_media.len()), "Telegram takes no other block");
                self.blocks += 1;
                for enums::InputSingleMedia::Media(one) in m.multi_media {
                    let chat = m.peer.clone();
                    if let Err(no) = self.arrives(chat, one.message, Some(one.media), self.blocks) {
                        return Some(no);
                    }
                }
                return Some(updates(None));
            }
            _ => return Some(error(400, "NOT_KNOWN_HERE")),
        };
        if let Some(no) = self.refused("post") {
            return Some(no);
        }
        Some(self.arrives(chat, text, media, 0).map_or_else(|no| no, |()| updates(None)))
    }

    fn arrives(&mut self, chat: enums::InputPeer, text: String, media: Option<enums::InputMedia>, block: usize) -> Result<(), Vec<u8>> {
        let mut sent = Sent { text, block, ..media.map(|m| self.opened(m)).unwrap_or_default() };
        (sent.chat, sent.pass) = match chat {
            enums::InputPeer::Channel(c) => (c.channel_id, c.access_hash),
            enums::InputPeer::User(u) => (u.user_id, u.access_hash),
            _ => panic!("no such chat"),
        };
        if sent.chat == CHANNEL && sent.pass != PASS {
            return Err(error(400, "CHANNEL_INVALID"));
        }
        self.sent.push(sent);
        Ok(())
    }

    fn opened(&mut self, media: enums::InputMedia) -> Sent {
        let mut sent = Sent::default();
        match media {
            enums::InputMedia::UploadedDocument(d) => {
                (sent.name, sent.bytes) = self.take(&d.file);
                if let Some(p) = &d.thumb {
                    sent.picture = self.take(p).1;
                }
                sent.file = Some(d);
            }
            enums::InputMedia::UploadedPhoto(p) => sent.picture = self.take(&p.file).1,
            enums::InputMedia::Document(t::InputMediaDocument { id: enums::InputDocument::Document(d), .. }) => {
                assert!(d.access_hash == PASS && d.file_reference == [7; 20]);
                sent = self.kept[d.id as usize - 1].clone();
            }
            _ => panic!("nothing like that is sent"),
        }
        sent
    }

    fn part(&mut self, file: i64, n: i32, bytes: Vec<u8>, yes: Vec<u8>) -> Option<Vec<u8>> {
        if let Some(no) = self.refused("part") {
            return Some(no);
        }
        if self.stuck_after.is_some_and(|most| self.got >= most) {
            return None;
        }
        self.got += 1;
        self.parts.entry(file).or_default().insert(n, bytes);
        Some(yes)
    }
}

/// One connection of a client's.
struct Talk {
    to: TcpStream,
    sent: i32,
    session: i64,
    id: i64,
}

impl Talk {
    async fn read(&mut self) -> std::io::Result<Vec<u8>> {
        let len = self.to.read_u32_le().await? as usize;
        let mut rest = vec![0; len - 4];
        self.to.read_exact(&mut rest).await?;
        rest.truncate(len - 8);
        Ok(rest.split_off(4))
    }

    async fn write(&mut self, content: bool, body: &[u8]) -> std::io::Result<()> {
        self.id += 4;
        let mut out = raw(&[&|o| {
            put(o, 0i64);
            put(o, self.session);
            put(o, self.id);
            put(o, content as i32);
            put(o, body.len() as i32);
            o.extend(body);
        }]);
        let (pad, n) = get_padding_data_v2(out.len());
        out.extend(&pad[..n]);
        let msg_key = encrypt_data_v2(&mut out, &moved(8));
        let mut whole = (out.len() as u32 + 36).to_le_bytes().to_vec();
        whole.extend(self.sent.to_le_bytes());
        whole.extend(AuthKey::from_bytes(secret()).key_id());
        whole.extend(msg_key);
        whole.extend(out);
        let mut crc = flate2::Crc::new();
        crc.update(&whole);
        whole.extend(crc.sum().to_le_bytes());
        self.sent += 1;
        self.to.write_all(&whole).await
    }

    async fn go(&mut self, seen: &Mutex<Seen>, mut tells: broadcast::Receiver<Vec<u8>>) -> std::io::Result<()> {
        loop {
            // Whatever there is to tell is told after the next question.
            let mut ready = [0];
            tokio::select! {
                n = self.to.peek(&mut ready) => if n? == 0 { return Ok(()) },
                Ok(news) = tells.recv() => {
                    if self.session != 0 {
                        self.write(true, &news).await?;
                    }
                    continue;
                }
            }
            let mut buf = self.read().await?;
            let back = moved(-8);
            assert_eq!(buf[..8], AuthKey::from_bytes(secret()).key_id(), "it's the key that was saved");
            buf[..8].copy_from_slice(&back.key_id());
            let plain = decrypt_data_v2(&mut buf, &back).unwrap();
            let c = &mut Cursor::from_slice(plain);
            let (_salt, session) = (i64::deserialize(c).unwrap(), i64::deserialize(c).unwrap());
            self.session = session;
            let mut asked = vec![message(c)];
            if u32::from_bytes(&asked[0].1).unwrap() == 0x73f1f8dc {
                let all = asked.remove(0).1;
                let c = &mut Cursor::from_slice(&all[4..]);
                asked = (0..i32::deserialize(c).unwrap()).map(|_| message(c)).collect();
            }
            for (id, mut body) in asked {
                if u32::from_bytes(&body).unwrap() == 0x3072cfa1 {
                    let packed = Vec::<u8>::from_bytes(&body[4..]).unwrap();
                    body.clear();
                    std::io::Read::read_to_end(&mut GzDecoder::new(&packed[..]), &mut body)?;
                }
                match u32::from_bytes(&body).unwrap() {
                    // That it got something.
                    0x62d6b459 => continue,
                    // A ping.
                    0xf3427b8c => {
                        let pong = raw(&[&|o| {
                            put(o, 0x347773c5u32);
                            put(o, id);
                            o.extend(&body[4..12]);
                        }]);
                        self.write(false, &pong).await?;
                        continue;
                    }
                    _ => {}
                }
                let Some(answer) = seen.lock().unwrap().answer(&body) else { continue };
                let result = raw(&[&|o| {
                    put(o, 0xf35c6d01u32);
                    put(o, id);
                    o.extend(&answer);
                }]);
                self.write(true, &result).await?;
            }
        }
    }
}

fn message(c: &mut Cursor) -> (i64, Vec<u8>) {
    let (id, _seq) = (i64::deserialize(c).unwrap(), i32::deserialize(c).unwrap());
    let mut body = vec![0; i32::deserialize(c).unwrap() as usize];
    c.read_exact(&mut body).unwrap();
    (id, body)
}

impl Fake {
    pub async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let std::net::SocketAddr::V4(at) = listener.local_addr().unwrap() else { unreachable!() };
        let (seen, (tell, _)) = (Arc::new(Mutex::new(Seen::default())), broadcast::channel(16));
        let (s, tells) = (seen.clone(), tell.clone());
        let runs = tokio::spawn(async move {
            let mut all = tokio::task::JoinSet::new();
            while let Ok((to, _)) = listener.accept().await {
                let (seen, tells) = (s.clone(), tells.subscribe());
                let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
                let mut talk = Talk { to, sent: 0, session: 0, id: (id << 32) + 1 };
                all.spawn(async move { talk.go(&seen, tells).await });
            }
        });
        Self { at, seen, tell, runs }
    }

    /// Makes an account come here. Agreeing on a key is left out: that takes
    /// one that only Telegram has.
    pub fn lead(&self, a: &mut Account) {
        a.at = Some(self.at);
        if a.keys.is_empty() {
            a.keys = SessionData::default().dc_options.into_keys().map(|dc| (dc, hex::encode(secret()))).collect();
        }
    }

    pub fn account(&self) -> Account {
        let mut a = Account::new(TOKEN, "12345", HASH).unwrap();
        self.lead(&mut a);
        a
    }

    /// Somebody posts that in the channel.
    pub fn post(&self, pts: i32, text: &str) {
        let update = raw(&[&|o| {
            put(o, t::UpdateNewChannelMessage::CONSTRUCTOR_ID);
            put(o, t::Message::CONSTRUCTOR_ID);
            put(o, 1u32 << 14);
            put(o, 0u32);
            put(o, pts);
            put(o, enums::Peer::Channel(t::PeerChannel { channel_id: CHANNEL }));
            put(o, 1i32);
            put(o, text.to_string());
            put(o, pts);
            put(o, 1i32);
        }]);
        let _ = self.tell.send(updates(Some(update)));
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.seen.lock().unwrap().sent.clone()
    }

    pub fn fail(&self, what: &'static str, code: i32, name: &'static str) {
        self.seen.lock().unwrap().errors.push((what, code, name));
    }
}
