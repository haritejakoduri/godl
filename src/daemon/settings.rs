//! Reading and changing the daemon's settings.

use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{Result, bail};

use super::{Daemon, client, torboxonly, web};
use crate::{
    browsers, disk, folders, kinds, limiter, paths,
    proxy::Proxy,
    sponsor,
    store::{EVERY_DAY, JobOptions, Settings, VIA_P2P, VIA_TORBOX},
    torbox,
};

impl Daemon {
    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    /// Puts saved settings into effect. The global cap reaches downloads
    /// already running: it belongs to the connection, and someone
    /// lowering it wants their line back now.
    pub(super) fn adopt_settings(&self, s: Settings) {
        self.keep_pace(&s);
        self.use_proxy(&s);
        *self.settings.write().unwrap() = s;
    }

    /// Sets how fast everything together goes at this time of day. A video
    /// that yt-dlp fetches keeps to what it was when it started.
    pub(super) fn keep_pace(&self, s: &Settings) {
        let cap = super::hold::cap(s, chrono::Local::now());
        self.global_limiter.set_rate(cap);
        self.torrents.set_global_limit(cap);
    }

    /// Refuses anything invalid outright, so what's saved is always
    /// exactly what was asked for.
    pub(super) async fn apply_settings(self: &Arc<Self>, mut s: Settings) -> Result<Settings> {
        if s.max_concurrent < 0 {
            bail!("max concurrent downloads can't be negative");
        }
        for rate in [&s.default_rate_limit, &s.global_rate_limit] {
            if !rate.is_empty() {
                limiter::parse_rate(rate)?;
            }
        }
        if s.auto_retry_max_attempts < 1 {
            bail!("auto-retry max attempts must be at least 1");
        }
        if ![s.hours_from, s.hours_to].iter().all(|m| (0..24 * 60).contains(m)) || (s.hours_on && s.hours_from == s.hours_to) {
            bail!("the times to download at need a beginning and another end");
        }
        if !(1..=24).contains(&s.follow_hours) {
            bail!("godl can look for new videos every 1 to 24 hours");
        }
        if !(1..=10).contains(&s.site_at_once) || !(0..=300).contains(&s.site_gap) || !(0..=1000).contains(&s.site_hourly) {
            bail!("from a video site it can be 1 to 10 at once, up to 300 seconds between them, and up to 1000 an hour");
        }
        let days = |d: i64| (1..=EVERY_DAY).contains(&d);
        if !days(s.hours_days) || !days(s.slow_days) {
            bail!("choose at least one day");
        }
        if ![s.slow_from, s.slow_to].iter().all(|m| (0..24 * 60).contains(m)) || (s.slow_on && s.slow_from == s.slow_to) {
            bail!("the slower times need a beginning and another end");
        }
        if s.slow_on && limiter::parse_rate(&s.slow_rate)? == 0 {
            bail!("say how fast it may be then, such as 2M");
        }
        if !(0..=1000).contains(&s.min_free) || !(1..=365).contains(&s.clean_days) {
            bail!("up to 1000 GB can be kept free, and watched films 1 to 365 days");
        }
        s.proxy = s.proxy.trim().into();
        Proxy::new(&s.proxy, &s.proxy_sites)?;
        for (kind, dir) in &s.sort_folders {
            if !kinds::is_kind(kind) || !(dir.is_empty() || Path::new(dir).is_absolute()) {
                bail!("{dir:?} can't be the folder for {kind:?}");
            }
        }
        s.sign_in_with = s.sign_in_with.trim().into();
        if !s.sign_in_with.is_empty() && browsers::name(&s.sign_in_with).is_none() {
            bail!("godl can’t use the sign-in of {:?}", s.sign_in_with);
        }
        if !["", sponsor::SKIP, sponsor::CUT].contains(&s.sponsors.as_str()) {
            bail!("sponsor parts can be skipped or cut out, and not {:?}", s.sponsors);
        }
        if !["", "followed", "all"].contains(&s.telegram_delete.as_str()) {
            bail!("what was sent to Telegram is deleted here if it's all, followed or nothing, and not {:?}", s.telegram_delete);
        }
        if !["", "all", "none"].contains(&s.telegram_send.as_str()) {
            bail!("all downloads go to Telegram, none, or those of followed channels, and not {:?}", s.telegram_send);
        }
        self.check_folders(&mut s)?;
        web::validate(&s)?;
        self.check_torbox_key(&mut s).await?;
        // Before saving: "on" with a port that's taken isn't what was
        // asked for either.
        self.sync_web(&s).await?;
        if let Err(e) = self.store.save_settings(&s) {
            let _ = self.sync_web(&self.settings()).await;
            return Err(e);
        }
        if s.show_tray != self.settings.read().unwrap().show_tray {
            client::show_tray(s.show_tray);
        }
        let peers = self.torrents.peers();
        let opens = !s.archive_passwords.is_empty() && s.archive_passwords != self.settings.read().unwrap().archive_passwords;
        let signed_in = !s.sign_in_with.is_empty() && s.sign_in_with != self.settings.read().unwrap().sign_in_with;
        let auto = (s.follow_auto != self.settings().follow_auto).then_some(s.follow_auto);
        self.adopt_settings(s.clone());
        if let Some(auto) = auto {
            self.follow_all_so(auto)?;
        }
        if opens {
            self.unlock_all();
        }
        if self.torrents.peers() != peers {
            self.torrents_anew().await;
        }
        if signed_in {
            self.ask_sites_again(true);
            self.look_again_where_refused();
        }
        self.follow_replan();
        self.start_queued();
        Ok(s)
    }

    /// Checks folders that are new: one that was fine may be on a drive that
    /// isn't there just now, and other settings can still be changed then.
    fn check_folders(&self, s: &mut Settings) -> Result<()> {
        let now = self.settings();
        s.download_dir = s.download_dir.trim().into();
        if !s.download_dir.is_empty() && s.download_dir != now.download_dir {
            s.download_dir = self.usable_folder(&s.download_dir)?;
        }
        for (kind, dir) in s.sort_folders.iter().filter(|(k, d)| !d.is_empty() && now.sort_folders.get(*k) != Some(d)) {
            if disk::wait(|| self.folders.is_private(Path::new(dir))) {
                bail!("{dir:?} can't be the folder for {kind:?}: godl keeps its own things there");
            }
        }
        Ok(())
    }

    /// A folder to save to from now on, checked. Empty if that's the usual
    /// one, which stays that even if the system moves it.
    pub(super) fn usable_folder(&self, dir: &str) -> Result<String> {
        disk::wait(|| {
            let dir = self.folders.usable(dir)?;
            self.save_drives();
            let usual = self.usual_downloads().is_ok_and(|u| folders::same(&u, &dir));
            Ok(if usual { String::new() } else { paths::to_string(&dir) })
        })
    }

    /// Catches a mistyped key here rather than at the first torrent. Only
    /// TorBox rejecting it counts: being unreachable isn't the key's
    /// fault.
    async fn check_torbox_key(&self, s: &mut Settings) -> Result<()> {
        s.torbox_api_key = s.torbox_api_key.trim().to_string();
        if !s.torbox_ready() || s.torbox_api_key == self.settings.read().unwrap().torbox_api_key {
            return Ok(());
        }
        let client = torbox::Client::new(&s.torbox_api_key)?;
        if let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(15), client.me()).await
            && torbox::unauthorized(&e)
        {
            bail!("TorBox didn't accept that API key — copy it again from torbox.app → Settings");
        }
        Ok(())
    }

    /// Settles whether a new torrent goes through TorBox. The answer is
    /// stored with the job, so a later settings change doesn't switch it
    /// half way through.
    pub(super) fn resolve_via(&self, o: &mut JobOptions) -> Result<()> {
        torboxonly::settle(o)?;
        let s = self.settings.read().unwrap();
        match o.via.as_str() {
            VIA_TORBOX if !s.torbox_ready() => bail!("TorBox isn't set up — add your TorBox API key in Settings first"),
            VIA_TORBOX => {}
            VIA_P2P => o.via.clear(),
            "" if s.torbox_default && s.torbox_ready() => o.via = VIA_TORBOX.into(),
            "" => {}
            other => bail!("unknown way to fetch a torrent {other:?} (want torbox or p2p)"),
        }
        Ok(())
    }
}
