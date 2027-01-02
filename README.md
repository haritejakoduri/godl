# godl

[![CI](https://github.com/haritejakoduri/godl/actions/workflows/ci.yml/badge.svg)](https://github.com/haritejakoduri/godl/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/haritejakoduri/godl)](https://github.com/haritejakoduri/godl/releases/latest)
[![Rust version](https://img.shields.io/badge/rust-1.93%2B-orange)](Cargo.toml)
[![License: MIT](https://img.shields.io/github/license/haritejakoduri/godl)](LICENSE)

A download manager for direct HTTP(S) links, BitTorrent,
yt-dlp-supported social/media sites, and WebDAV servers — and it can
also serve a local folder the same way (`godl serve`), for other
devices to browse and download from. Downloads run in a background
daemon, so they keep going after you close the terminal. Follow them in
a full-screen dashboard there, or in a window of its own (`godl web`),
which is the same on a computer, on a phone and in the Android app.

![godl's Downloads on a computer by day, and on a phone by night](docs/godl.webp)

## Demo

<video src="https://github.com/user-attachments/assets/44e35499-21d1-4fd0-b3b5-6e8662d461b5" controls muted title="godl demo"></video>


## Install

Grab the latest build for your OS and architecture from the
[Releases page](https://github.com/haritejakoduri/godl/releases/latest).
Every one is a single file with no runtime dependencies.

| | x86-64 | ARM 64-bit | ARM 32-bit |
|---|---|---|---|
| **Linux** | `godl-<v>-linux-amd64`, `.deb`, `.rpm` | `godl-<v>-linux-arm64`, `.deb`, `.rpm` | `godl-<v>-linux-armv7` |
| **macOS** | `godl-<v>-darwin-amd64` | `godl-<v>-darwin-arm64` | — |
| **Windows** | `godl-setup-<v>.exe` | `godl-<v>-windows-arm64.exe` | — |

The ARM builds cover a Raspberry Pi, an ARM NAS or VPS, and a Windows
on ARM machine. They also run on Android under
[Termux](https://termux.dev), needing no glibc to link against.

**Android** has an app, `godl-<v>-android.apk`, for Android 8 and later
on arm64: godl's own web interface around a godl running on the phone
itself. Share a link to it from any other app, YouTube or TikTok
included, or open a magnet link; downloads go to `Download/godl`, carry
on when you leave the app, and open in the phone's own apps. Meanwhile a
message shows how far they are, with buttons to pause everything or add
another, and one for each that has arrived lets you watch or share it
right away.

You can also use the web interface of a godl running on a computer or
NAS (see [`godl web`](#godl-web--the-web-interface)), which is the way
to do it on an iPhone.

On a phone that page is an ordinary web page, and on **iOS** Safari's
*Add to Home Screen* turns it into a standalone app. On **Android**,
Chrome's *Install* only appears for a page a browser considers secure,
which means HTTPS or localhost — so over plain http the home-screen
entry is a shortcut that opens in the browser, not an installed app.
`godl web --network --https` fixes that (see below); without it,
installing properly only works on the machine running godl, where the
address is `127.0.0.1` and so counts as secure either way.

### Windows

Double-click `godl-setup-<version>.exe`. It installs godl to
`%LOCALAPPDATA%\Programs\godl`, adds that to your PATH (no reboot needed —
just open a new terminal), and adds an entry under **Settings → Apps** for
uninstalling later. Running a newer installer over an existing install
upgrades it in place.

**You'll likely see a "Windows protected your PC" SmartScreen warning** —
that's expected for any new app from a small/independent publisher and
isn't specific to godl; it happens because the file hasn't built up
download reputation yet, and only goes away for good with a paid
code-signing certificate. To proceed: click **More info**, then **Run
anyway**.

To uninstall: **Settings → Apps → godl → Uninstall**.

### Android

Download `godl-<version>-android.apk` on the phone and open it. Android
asks once whether the browser or file manager you opened it with may
install apps. The app isn't on Google Play, which doesn't allow apps that
download from YouTube.

It keeps itself up to date: every day it looks for a newer release, and
gets it over Wi-Fi. For it to install that, Android wants your OK once —
tap **Settings → Updates → Allow** in godl, or wait until there is one.
From Android 12 on, updates then go in by themselves while godl isn't in
use; before that, Android asks you each time. Your downloads and settings
stay.

It saves to `Download/godl`, and can use Download and Documents without
asking. Choosing any other folder, an SD card, or sharing files other apps
saved takes Android's *All files access*: godl explains that and opens the
setting then, and never before.

### Linux (Debian/Ubuntu)

Double-click `godl_<version>_<arch>.deb` in your file manager, or:

```sh
sudo apt install ./godl_<version>_amd64.deb   # Intel/AMD
sudo apt install ./godl_<version>_arm64.deb   # Raspberry Pi, ARM server
```

Installs to `/usr/bin/godl`. To uninstall: `sudo apt remove godl` (or
`sudo apt purge godl` to also wipe job history and cached yt-dlp/ffmpeg).

### Linux (Fedora/RHEL/other RPM-based distros)

Double-click `godl-<version>-1.<arch>.rpm` in your file manager, or:

```sh
sudo dnf install ./godl-<version>-1.x86_64.rpm    # Intel/AMD
sudo dnf install ./godl-<version>-1.aarch64.rpm   # ARM 64-bit
```

Installs to `/usr/bin/godl`. To update later: `godl update` (it
downloads the newer `.rpm` and runs `dnf` for you). To uninstall:
`sudo dnf remove godl`.
Unlike `apt purge`, `dnf` has no separate "also wipe application data"
step — job history and cached yt-dlp/ffmpeg under
`~/.local/share/godl` are always left in place; remove that directory
yourself if you want it gone too.

### macOS / other Linux (no package manager, no sudo)

```sh
git clone https://github.com/haritejakoduri/godl.git
cd godl
./scripts/install.sh
```

Builds from source (requires Rust 1.93+ and a C compiler, see
[below](#building-from-source)) and installs to `~/.local/bin`
(override with `GODL_INSTALL_DIR`). Re-run anytime to update.

```sh
./scripts/uninstall.sh            # keeps job history and cached yt-dlp/ffmpeg
./scripts/uninstall.sh --purge    # also wipes ~/.local/share/godl
```

Every uninstall path stops the background daemon if it's running —
this script asks first, while `apt remove`/`purge`, `dnf remove`, and
the Windows installer do it automatically, best-effort, with no
prompt (package/installer uninstalls typically can't prompt anyway).
Either way, stopping it only pauses in-progress downloads, which
resume automatically on your next install.

## Usage

New to godl? `godl guide` opens an illustrated user guide in your
browser. It goes by what you want to do, on the page first and then in a
terminal. It is built into the binary, so it works offline (`godl guide
-o guide.html` saves it as a file instead). The rest of this section is
the full reference.

```sh
godl url https://example.com/big-file.iso -o out.iso -c 8
godl url https://example.com/big-file.iso -o out.iso -R 2M   # cap at 2MiB/s
godl url https://example.com/big-file.iso -o out.iso --sha256 <64-char-hex>   # verify on completion
godl url https://example.com/private.zip --cookies cookies.txt -H "Authorization: Bearer <token>"
godl url -i links.txt -o ~/Downloads/batch   # one job per line ("-" reads stdin)
godl social https://example.com/watch?v=xyz -o ~/Videos -p 1080p
godl social <link> --cookies-from-browser firefox   # login-only / age-restricted videos
godl torrent "magnet:?xt=urn:btih:..." -o ~/Downloads
godl torrent "magnet:?..." --list-files      # see what's inside first
godl torrent "magnet:?..." --files "*.mkv" --seed-ratio 1.0
godl stream <job-id>                          # watch a torrent while it downloads
godl play <link> -p 720p                      # watch a YouTube/social link, no download
godl connection add mynas --url https://dav.example.com/remote.php/dav/files/alice/ --username alice
godl webdav mynas /Photos -o ~/Photos     # a file or a whole folder, recursively
godl serve ~/Public -p 8080 --username alice   # share a folder, over WebDAV + browser

godl status                 # all of it in a full screen, live
godl web                    # the same, plus a video player, in its own window
godl list                   # one-shot table, for scripts
godl pause <job-id>         # or --all
godl resume <job-id>        # or --all
godl retry <job-id>         # re-run from scratch
godl retry --refused        # all that a video site refused, one at a time at first
godl cancel <job-id>
godl remove <job-id>        # drop from the list, keep the downloaded file
godl rm <job-id> --purge    # and put the downloaded file in the Recycle Bin/Trash
godl rename <job-id> "New name"      # the file on disk too
godl next <job-id>          # before the other ones that wait
godl new-link <job-id> <link>        # go on from a fresh link to the same file
godl show <job-id>          # in the file manager
godl when-done shutdown     # or sleep, once everything is here; this time only
godl open "magnet:?..."     # or a .torrent file: fills it in on the page
```

Job state and logs live under `~/.local/share/godl` (override with
`GODL_DATA_DIR`).

Every download — `url`, `social`, `torrent`, `webdav`, from the CLI or
the terminal — goes to a `godl` folder in your **actual system Downloads
folder** when you don't pass `-o`: in the real Windows known-folder path
(which a user can relocate to another drive via Explorer) on Windows,
your Linux desktop's configured XDG user-dirs location (which can be
relocated, or in a non-English locale renamed entirely) on Linux, and
`~/Downloads` — already correct there — on macOS. godl makes the folder
itself.

**Download folder** in Settings, on the page or in `godl status`, takes
any other, on another drive too. New downloads then go there, those of
channels you follow and the folders that files are sorted into included;
what you already have stays where it is. `GODL_DOWNLOADS_DIR` stands in
for the usual folder, exactly as it is written, while none is chosen.

When the drive or SD card a download goes to isn't connected, the
download waits and says so, and goes on by itself once it's back. godl
doesn't make a folder of the same name in its place.

`-R`/`--limit-rate` (on `url`, `social`, `torrent`, and `webdav`) caps
that job's own transfer speed, e.g. `-R 500K` or `-R 2M` (accepts a bare
byte count too). Each job's cap is independent and survives pause/
resume/retry. A job that doesn't pass `-R` at all falls back to the Settings tab's **default rate limit** (see `godl
status` below), if one's set — `-R` always wins when both are present.

### `godl url` — direct HTTP(S) downloads

Resumable, and splits into concurrent chunks when the server supports
range requests (`-c`/`--connections`).

`--sha256 <hex>` is opt-in verification: without it, `godl url` behaves
exactly as before. When set, godl hashes the completed file and compares
it against the digest you passed, exactly once, after the download
reaches 100% (there's no per-chunk hashing — a plain HTTP source has no
manifest of per-chunk hashes to check against, unlike BitTorrent, which
gets that for free from the protocol). On a match, nothing changes. On a
mismatch, godl deletes the file and fails the job with an explanation —
this almost always means the source served corrupted or tampered data in
transit, not a godl bug, but because the digest covers the whole file
there's no way to know which part was bad, so `godl retry` has to
redownload the whole thing rather than repairing just the bad bytes (the
same tradeoff `curl`/`wget`/`aria2` make with whole-file checksums).

#### Headers and cookies

For downloads behind a login, a token or a picky CDN:

```sh
godl url <link> -H "Authorization: Bearer abc"     # any header; repeatable
godl url <link> --user-agent "Mozilla/5.0 ..." --referer https://example.com/
godl url <link> --cookie "session=abc; theme=dark"
godl url <link> --cookies cookies.txt              # a browser's cookies.txt export
```

`--cookies` takes the Netscape `cookies.txt` format that browser
"export cookies" extensions, curl and yt-dlp all use. A whole-browser
export is safe to pass: each request only gets the cookies whose
domain, path and `Secure` flag match it, and expired ones are skipped.
Headers and cookies go on every request the job makes — the size
probe, the filename lookup and each chunk — and are saved with the job,
so pause/resume/retry keep sending them (the cookies file is re-read on
each start, so refreshing it and retrying just works). A redirect to a
different domain drops `Cookie`/`Authorization`, so they can't leak to
a third-party host.

#### FTP, FTPS and SFTP

`ftp://`, `ftps://` and `sftp://` links work like any other, resuming
included, over one connection each. A login can be in the link
(`sftp://alice@nas.home/films/a.mkv`, with or without `:password`);
otherwise godl asks for it, on the page or in the terminal. Passwords are
taken out of the link and kept in `logins.json` in the data folder, which
only you can read, and never appear in the list or the log. A link that
ends in `/` is a folder: the page lists its files to choose from, and
`godl url` downloads all of them, at most 1000.

The first time, godl remembers an SFTP server's host key. If the server
later shows another one, godl refuses to log in; `godl trust <job-id>`, or
**Trust the server's new key** on the page, accepts it. `ftps://` checks
the server's certificate as browsers do. Plain `ftp://` is not encrypted.

#### Many links at once

A range in brackets stands for a link each: `photo[01-50].jpg` (zeros are
kept), `[a-f]`, or `[0-100:10]` for every tenth; at most 1000. The page
shows how many there are, and the first and the last, before anything is
added. `--as-is` takes the brackets as they are. In a server's name, such
as an IPv6 address, they always are.

`-i`/`--input-file` reads links from a file, one per line (blank lines
and `#` comments are skipped), or from stdin with `-i -`. Each link
becomes its own job, and one bad link doesn't stop the rest. With
several links `-o` is the directory they're saved into, and two links
that would produce the same filename get `name (2).ext` instead of
overwriting each other. `godl social` and `godl torrent` take `-i` too.

A link to a video in pieces (an HLS playlist, `.m3u8`) is downloaded as the
video, the way `godl social` does it; name the output `.m3u8` to keep the
playlist itself.

### `godl social` — yt-dlp-supported sites

Runs in the background like `url`/`torrent` and returns immediately, with
live progress/speed/ETA in `status`/`list`. Pass `--wait`/`-w` to instead
stay attached and stream yt-dlp's own output.

Login-only, private, members-only and age-restricted videos usually just
need your browser's cookies: `--cookies-from-browser firefox` (or
`chrome`, `edge`, `brave`, `safari`, ... — anything yt-dlp's own flag
accepts) reads them straight from the browser, and `--cookies
cookies.txt` takes an exported file. `-H`, `--user-agent` and
`--referer` work the same as on `godl url`. `--list-formats` uses them
too, so you can see what a logged-in account gets before downloading.

To have godl do that for every video, choose the browser once: **Sign in
to video sites with** in Settings, on the page or in `godl status`. It
lists the browsers it finds on the computer godl runs on, Flatpak and
Snap ones included, and is off to begin with. The one chosen is used for
new downloads, for trying again, for the channels you follow, and for
looking a video up or just watching it, unless a download has cookies of
its own. The site then sees all of these as yours, and Google can
restrict an account for downloading: use a spare one, and sign in to the
site with it in that browser first. godl itself never reads the cookies;
yt-dlp does, and sends them to the video's own site only. On Windows,
Chrome and Edge often keep theirs locked; Firefox usually works. The
phone apps don't have this.

When a site refuses, godl says why: "YouTube thinks this is a bot", or
"This video needs an account", which is so for private, members-only and
age-restricted ones. After the first of these it leaves that site alone
for a while, 15 minutes at first and up to 6 hours if it keeps refusing.
Other downloads from there and the channels you follow on it wait, and
say until when. Then godl tries one, and only if that works do the rest go
on, a few at a time at first. With **Try again when one fails** on, those
it refused are tried again then too, however often that takes. Trying one
again by hand doesn't wait, nor does choosing a browser, and **Try all
again** on the page, `A` in `godl status` or `godl retry --refused` does
it for everything that was refused.

`-p`/`--preset` picks a video/audio quality by name — the easiest way
to pick a resolution without knowing yt-dlp's format-selector syntax:

```sh
godl social <link>                 # best combined quality (default)
godl social <link> -p 1080p        # cap at 1080p, best audio
godl social <link> -p 720p         # cap at 720p, best audio
godl social <link> -p 480p         # cap at 480p, best audio
godl social <link> -p worst        # lowest quality (quick preview/test)
godl social <link> -p audio        # audio only, best available quality
```

A cap goes by a picture's shorter side, so an upright video of 720x1280
is 720p too. A link that has nothing that small gets the smallest it has.

YouTube now hides its streams behind a small script the client has to
run, so yt-dlp needs a JavaScript runtime: godl hands it deno, node or
bun if one is installed, and otherwise downloads and verifies its own
copy of deno the first time it's needed. (The Android app comes with
QuickJS.)

`godl social --list-presets` prints the full list. For full control,
`-f`/`--format` instead passes a selector straight through to yt-dlp
(not together with `-p`):

```sh
godl social <link> -f "bv*+ba"                                 # best video + best audio, merged
godl social <link> -f "bv*[height<=1080]+ba"                   # cap at 1080p, best audio
godl social <link> -f "bv*[height<=720]+ba/b[height<=720]"     # 720p, falling back to combined
```

Not sure what's available for a link? List formats first, without
downloading anything:

```sh
godl social <link> --list-formats
```

**Songs.** Sound on its own gets its title, artist, album, year and cover
saved inside the file. The web interface shows them first, so they can be
put right. A playlist or an album comes as songs too: choose **Songs** on
the page, which links to YouTube Music start out with, or `-p audio`. It's
the best sound the site has, kept as it is and not converted. With YouTube
Music Premium, signing in with a browser gets its higher quality.

An album goes in a folder of its own, `Artist - Album`, with its songs
numbered, and a playlist in one that's called like it. In there is also a
playlist file (`.m3u8`) with the songs in their order, for other players. If
some of the songs couldn't be had, the download says which and why, and
**Try these again** asks for only those. Lyrics are saved with songs where
there are any: in the song itself, and with their times in an `.lrc` file
beside it. For that, the title and artist of each song are sent to
[LRCLIB](https://lrclib.net), a free service; **Save lyrics with songs** in
Settings turns it off.

**Only a part, or a post's pictures:**

```sh
godl social <link> --from 2:10 --to 5:40   # its file's name says which part
godl social <link> --photos                # all pictures of a post, full size
godl social <link> --photos 1,3            # the first and the third
```

Pictures come from Instagram, X, Reddit, Tumblr, Pinterest and the other
sites [gallery-dl](https://github.com/mikf/gallery-dl) knows, though not
from Threads. godl fetches it the first time it's needed, a separate
program under the GPL-2.0. Where its makers have no build for a machine,
such as ARM Linux, an installed one is used.

The terminal (`a` in `godl status`) and the web interface offer the same
qualities, with the size of each, once they've had a look at the link.

**Sponsor parts.** godl can skip them in YouTube videos, or cut them out,
along with the channel's own ads and "please subscribe". Choose under
*Sponsor parts in YouTube videos* in the settings; it's off until you do.
Volunteers mark them at [SponsorBlock](https://sponsor.ajay.app), which is
free and learns something about which videos you download or watch.
*Skip them* marks them as chapters in the file, and the web player and mpv
jump over them; VLC doesn't. *Cut them out* can't be undone, and can be a
little rough at the edges. For one download:

```sh
godl social <link> --sponsors cut   # or skip, or off
```

**Just watch it.** `godl play <link>` streams the link straight in
[mpv](https://mpv.io) (or [VLC](https://www.videolan.org/vlc/) if mpv
isn't installed) without creating a job or saving anything. `-p` and
`-f` pick the quality exactly as above:

```sh
godl play <link>              # best quality
godl play <link> -p 720p
godl play <link> -p audio     # audio only
```

One of the two players has to be installed already; yt-dlp doesn't —
godl hands the player its own copy. In `godl status`, give a video's link
to `a` and choose "Watch without saving it".

[yt-dlp](https://github.com/yt-dlp/yt-dlp) and, for muxing separate
video/audio streams or taking the sound out of a video,
[ffmpeg](https://ffmpeg.org) are auto-downloaded and self-managed by
godl on first use where prebuilt builds exist for your machine — no
manual setup required, and no dependency on (or interference from)
anything already on your `PATH`; `godl update` keeps both current from
then on.

Where they don't exist, godl uses one you have installed instead.
That covers more machines than it sounds: yt-dlp publishes standalone
builds for Linux, macOS and Windows but not Android, and the ffmpeg
builds godl manages are **x86-64 Linux and Windows only** — so on a
Mac, a Raspberry Pi, an ARM server or in Termux, ffmpeg has to come from
you (`brew install ffmpeg`, `apt install ffmpeg`, `pkg install ffmpeg`).
The Android app has its own.
godl says which it used. If neither exists, it says that too, rather
than reporting it as "not found on `PATH`" without having looked.

Both downloads show a progress bar — ffmpeg's static build is a couple
of hundred megabytes, and it used to print one line and then sit there.
In a terminal the bar moves in place; piped to a file or a CI log it
becomes occasional lines instead of carriage returns.

`godl url`, `godl torrent`, and job management all work without either.

### `godl follow` — what's new, by itself

```sh
godl follow add https://www.youtube.com/@name -p 1080p   # a channel, or a video of it
godl follow add <playlist> --keep 10                     # older ones are deleted by themselves
godl follow list                                         # who you follow, and what's new
godl follow check                                        # look now
godl follow set <name> --download no                     # only list what's new
godl follow set <name> -o ~/Videos/Diaries               # save its videos there from now on
godl follow pause <name>                                 # for a while; all of them without a name
godl follow resume <name>                                # catches up on what came out meanwhile
godl follow resume <name> --from-now                     # leaves that out
godl follow remove <name>                                # its videos stay
godl follow add <feed> --with desktop --without beta     # a podcast, or a feed of torrents
godl follow import takeout.zip --list                    # what's in an export from Google Takeout
godl follow import takeout.zip --only "Slow Trains"      # follow that channel; or --all
```

The daemon looks for new videos every hour, or less often if you say so
in the settings, and downloads them as ordinary jobs; what was there
before you followed is left alone. With *Download new videos* off in the
settings, godl only lists them and tells you, and you choose which to
download, or all of them at once. That's for every channel and playlist;
each can then be set otherwise, and podcasts are always set one by one.
Streams and premieres come once they can be watched. `--keep` only
deletes what godl downloaded for that channel: never a video you've
moved, taken off the list, or are half-way through.

For a YouTube channel it reads the channel's small public feed, and only
asks the site itself when there's something new, or once a week. The looks
are spread evenly over the time between, also with hundreds of them. godl
remembers what it has downloaded and doesn't fetch it a second time by
itself; asked to by hand it says so, and does. Of an
album or a playlist that you add again, only the files that still exist are
left out. What you remove from godl is forgotten altogether.

While one is paused, godl doesn't look at it and its downloads are paused
with it, also over a restart; "Resume all" on the Downloads page leaves
those to their channel. Once it's resumed, half-finished downloads go on
from where they were. What came out during the pause is then downloaded as
well, or with `--from-now` only listed. What you had paused yourself before
stays paused.

RSS and Atom feeds are followed the same way, or a page that names one:
podcasts, and feeds of torrents. `--with` and `--without` go by the words
in a name.

An export from [Google Takeout](https://takeout.google.com) has the
channels and playlists you have at YouTube, in whatever language. Nothing
in it is followed or downloaded unless you say so. Of channels only new
videos come; of a playlist all of them, one after another.

### `godl telegram` — watch it anywhere, from your own Telegram

```sh
godl telegram connect                    # asks for your bot, then shows a code
godl telegram status                     # where files go, and how many wait
godl telegram send <job id>…             # what's here already
godl telegram stop <job id>…             # leaves them out again
godl url <link> --telegram yes           # this one too, or no; also social and torrent
godl telegram connect --again            # another channel, with the same bot
godl telegram off                        # signs the bot out and forgets it
godl follow set <name> --telegram no     # leaves one channel you follow out
```

A bot of your own sends finished downloads to a private channel of yours,
or to your chat with it, and you watch them wherever you have Telegram. It
takes a few minutes, once:

1. In Telegram, send `/newbot` to [@BotFather](https://t.me/BotFather). It
   gives you the bot's **token**.
2. Sign in at [my.telegram.org](https://my.telegram.org), open *API
   development tools* and fill in the form. It gives you an **API ID** and
   an **API hash**. They're free, and what lets a file be up to 2 GB
   instead of 50 MB.
3. Make a private channel, and add your bot to it as an admin that may post
   messages. Or leave that out, to have files in your chat with the bot.
4. Type the three in under *Settings → Telegram*, in the terminal or on the
   page. godl shows a code. Post it in the channel, or send it to the bot.
   That's how godl knows where to send; it does nothing anyone else says.

*Send by itself* says what goes there without being asked: only what's from
channels you follow, everything, or nothing. A new download asks as well, once
a bot is connected: *Send to Telegram* begins as the settings say, and what you
choose there is for that one. Anything else you send by hand:
`S` in the terminal, *Send to Telegram* on the page. *Delete here once it's
sent* keeps everything (as it is at first), or deletes what was sent by
itself, all of it or only what's from channels you follow. It only does so
once every file of a download is there; what you send by hand stays.

An album or a playlist of songs comes with its cover, name and number of songs
first, then its songs in order, ten together as one block. Of several, one
comes after the other, and godl says which song it's at. If it's cut off, it
goes on with the songs that are missing.

Files go one after another, and wait as long as Telegram says when it's too
much at once. Videos can be played there while they load, for which godl
may repackage a copy without changing the picture. What's larger than 2 GB
isn't sent, and godl says so. H.264 up to 1080p plays on about any phone;
VP9 and AV1, which YouTube has above that, not on every one.

The token and the sign-in stay on your computer. They aren't in a backup:
connect again after you've loaded one. What you send is kept by Telegram
under its rules, and isn't end-to-end encrypted.

### `godl torrent` — BitTorrent downloads

Takes a magnet link, a `.torrent` file or a link to one.

**Pick files.** `--list-files` shows what's inside, numbered, without
downloading any content (for a magnet link godl first fetches the file
list from peers, which can take a few seconds). `--files` then takes
numbers, ranges and glob patterns, comma-separated — patterns match
either the full path inside the torrent or just the file name:

```sh
godl torrent <magnet> --list-files
godl torrent <magnet> --files 2,5-7
godl torrent <magnet> --files "*.mkv,Extras/*"
```

The terminal and the web interface do this for you: give them a torrent,
and its files appear, all of them ticked, to choose from.

Progress, ETA and completion then count only the selected files. (Data
at the very edge of a selected file can share a piece with its
neighbour, so a sliver of an unselected file may still land on disk —
that's how BitTorrent pieces work, not a bug.)

**Seed.** By default a torrent stops sharing the moment it finishes.
`--seed-ratio 1.5` keeps uploading until you've sent 1.5x its size,
`--seed-time 2h` for two hours — with both, whichever comes first. The
job shows as `seeding` (with its live upload speed and ratio) and then
settles to `completed`. Seeding doesn't take up one of the Settings
tab's "max concurrent downloads" slots. Pausing or canceling a seeding
job just stops the seeding; the download stays completed. Seeding
doesn't survive a daemon restart — the job is marked completed.

**Through TorBox.** With a [TorBox](https://torbox.app) account, a
torrent can be downloaded by TorBox on its servers first and then come
to you over plain HTTPS, split into several connections like any `godl
url` download — usually much faster than peers for a torrent with few
seeds, and immediate for one TorBox already has ("cached"). Save your
API key (torbox.app → Settings) in the Settings tab (`s` in `godl
status`, or the web interface), then choose per torrent:

```sh
godl torrent <magnet> --torbox
godl torrent <magnet> --p2p       # past TorBox, when it's the default
godl torrent <magnet> --torbox-only   # into your TorBox account, and nowhere else
```

Once a key is saved, the terminal and the web interface let you choose
between TorBox and this computer for each torrent (the web page also says
whether TorBox already has it), and "Fetch torrents through TorBox" makes
TorBox the usual choice.
While TorBox works the job shows its progress (`TorBox: downloading
40% · 12 MB/s · 30 seeds`); then the chosen files download into the
same place godl's own client would put them. `--files` works the same
way, and so does changing the choice later. Pause/resume
picks up the same TorBox torrent and keeps finished files. Once the
files are here godl deletes the torrent from your TorBox account to
free the slot, unless "Keep them in my TorBox account" is on. One that was
in the account before stays, and so does one where TorBox can't say. TorBox
torrents aren't seeded or streamed from godl.

With "Only store it in TorBox" (`--torbox-only`) nothing comes to this
device: godl adds the torrent, shows how far TorBox is, and is done once
it's in your account. It takes no download slot and no room here. godl
never deletes such a torrent from the account by itself, not even when you
take the job off the list; `godl remove <job-id> --from-torbox` does both.
"Download here" (`godl download-here <job-id>`, with `--files` for only
some of it) fetches it later, and adds it to the account again should it be
gone by then.

**Stream while downloading.** `godl stream <job-id>` (or `o` in `godl
status`) plays a running torrent in mpv/VLC before it's finished. godl
serves the file to the player over a loopback-only HTTP address with a
random per-session token, and fetches the pieces just ahead of wherever
the player is reading first — including after you seek — so playback
starts after a few MB rather than after the whole file. With several
files it picks the largest video/audio file; `--file N` picks another
(numbered as in `--list-files`), and `--url` just prints the address
for another player. A finished job plays from disk.

### `godl connection` / `godl webdav` — WebDAV

`godl connection add <name> --url <http(s)://...> [--username ...] [--password ... | prompted]`
saves a named WebDAV connection (credentials live under godl's data
directory, readable only by your user account). `--insecure` skips TLS
certificate verification, for self-signed https servers.

```sh
godl connection add mynas --url https://dav.example.com/remote.php/dav/files/alice/ --username alice
godl connection list
godl connection remove mynas
```

`godl webdav <connection> <remote-path> [-o output-dir]` then downloads
from it: if `<remote-path>` is a file, just that file is fetched; if
it's a folder, the whole folder is downloaded recursively into
`-o/<folder name>`, preserving its own name and its full directory
structure underneath (so `godl webdav mynas /Photos` lands at
`<Downloads>/godl/Photos/...`, not with `Photos` itself dropped and its
contents dumped straight into `-o`). Without `-o`, it uses the same
download folder as every other command above. In the terminal
(`5` in `godl status`) you can look through a server's folders instead.
It says where files will land before you start and again once you have;
`D` downloads the whole folder you're in, whatever is chosen in it.

Every PROPFIND (browsing/walking a folder) and GET (downloading a
file) request against a connection retries on a `429 Too Many
Requests` response, honoring the server's own `Retry-After` header
when it sends one, otherwise backing off exponentially — some
cloud-storage-backed WebDAV services (TorBox in particular) rate-limit
aggressively enough that even a single request against the root can
get 429'd, especially right after browsing around, and that's worth
retrying rather than immediately failing the job.

Both kinds of request are also bounded so a connection that just goes
silent — accepts the request but never answers, or stops sending data
partway through a file — fails clearly instead of hanging forever: a
folder listing gives up after 3 minutes (well past the worst case of
the 429 retries above), and a download gives up after 90 seconds with
no new data, though a large file's overall transfer time is otherwise
unbounded. This matters most for a deep/multi-level folder, since
walking it fires off several listing requests at once — the more of
them there are, the higher the odds that one connection wedges, and
before this, that alone was enough to stall the whole folder's
download.

Connections are the first of what's meant to be a general "remote
storage" mechanism — Google Drive, OneDrive, and other cloud storage
providers are expected to become additional connection types the same
`godl connection` commands manage, alongside WebDAV.

### `godl serve` — share a local folder over HTTP(S)/WebDAV

The other direction: instead of connecting to someone else's server,
`godl serve <dir>` turns a local directory into one:

```sh
godl serve ~/Public -p 8080 --username alice          # http://<this machine>:8080
godl serve ~/Public --self-signed --username alice     # https://, untrusted cert
godl serve ~/Public --host 127.0.0.1                   # this machine only, no auth needed
```

It exposes the directory two ways at once:

- **A real WebDAV endpoint** at `/dav/` — mount it as a network drive in
  Windows Explorer, macOS Finder, or a Linux file manager, point
  `rclone` at it, or add it as a `godl connection` (the command prints
  the exact `godl connection add ...` line to run) and browse/bulk-
  download from it in godl's own terminal or page like from any other
  server.
- **A page** at `/` for any browser: look through the folder, play what's
  in it, and download all of it, or any mix of files and folders you
  tick, as one zip that keeps its structure, no mounting required.

It also shows a QR code. Whoever scans it is in without typing anything:
the code carries a key for this one share, not the password, and is worth
nothing once sharing stops.

By default it binds every network interface (`--host 0.0.0.0`), and
prints each interface's real, actually-connectable IP in the startup
banner — `0.0.0.0` itself isn't something another device can connect
to, so this saves hunting it down with `ip addr`/`ifconfig` yourself:

```
Serving /home/alice/Public
  Reachable at (use whichever address the other device can actually reach):
    http://127.0.0.1:8080/      (WebDAV: http://127.0.0.1:8080/dav/)
    http://192.168.1.42:8080/   (WebDAV: http://192.168.1.42:8080/dav/)
    http://10.0.0.5:8080/       (WebDAV: http://10.0.0.5:8080/dav/)
  ...
```

Read-only by default (pass `--allow-write` to let others add files and
delete them, on the page or over WebDAV). Binding to anything other than
`127.0.0.1`/`localhost` refuses to start unless you give it a password —
with `--username` for that name only, else for any — or explicitly
override with `--insecure-no-auth`: otherwise anyone who can reach the
address could download everything under `<dir>`. Bound to `127.0.0.1`
without a password, it only answers to an IP address or `localhost`, so
that no website can point its own name at it and read along.
A whole drive or your home folder is only shared with `--whole`, and the
folder godl keeps its own things in, your passwords among them, never
is: it's left out of what others see, whichever way they come.
`--tls-cert`/`--tls-key` serve a real certificate; `--self-signed`
generates a throwaway one for https:// without needing files (clients
will warn until you trust it — fine for your own devices on your own
network, not for anything wider). If `-p`'s port is already taken, it
tries the next few ports automatically and prints a warning saying
which one it actually picked — the printed URLs always reflect the
port it's really listening on.

### `godl status` — the terminal

![godl in a terminal: 29.7 MiB/s, three downloads in a table with their speed and time left, three ready to open, and the speed of the chosen one as a graph](docs/terminal.webp)

`godl` on its own opens the same. Almost all of the web interface is here
too, in six sections: Downloads, Watch, Following, TV, Devices and
Settings. `1` to `6` or `tab` go through them, `m` lists what you can do
with the one you're at, `?` shows the keys for where you are, and `q`
leaves, while your downloads go on. `ctrl+k` finds anything: a download, a
film, a channel, a setting, or something to do.

What's on its way comes first, each with its size, speed and time left;
what's ready to open is below that, the latest first, with a dot on what
you haven't opened yet. Above them are the speed of the last minutes, the
room on the disk and what came today, and below them more about the one
you're at.

It redraws only when something changes. `GODL_NO_ANIMATION=1` keeps
everything still, and so does `TERM=dumb`. It makes do with 256 colors or
16, does without any if `NO_COLOR` is set, and fits a window of 60 by 16
characters; in one of 100 by 30 there's room for all of it.

| Key | |
| --- | --- |
| `space` | Pause, resume, start now or try again |
| `p` | Pause all, or resume all |
| `enter` | Open it, and see its files |
| `o` | Watch it or listen to it |
| `a` | Add a download; or just paste its link, or many at once |
| `d` `D` | Remove it, or its files too (both ask first) |
| `e` `l` | Rename it, give it a new link |
| `O` `c` | Open its folder, copy its link |
| `K` `J` | Up or down the queue |
| `x` `R` | Cancel it, start it over |
| `v` `V` | Choose several, or all; the keys above are then for all of them |
| `A` | Try all again that a video site refused |
| `S` | Send it to your [Telegram](#godl-telegram--watch-it-anywhere-from-your-own-telegram), or don't after all |
| `z` | Sleep or shut down when everything is done |
| `/` | Search by name, link or folder |
| `t` `T` | Sort by something else, the other way round |
| `F` | Show only some: what's on its way, ready, not opened yet, or failed |
| `,` `.` `\` | Previous song, next one, pause |

The order and what's shown are kept for the next time, here and in a
server's folders. Changing them goes to the top of the list.

**Adding.** Give it a link, and it looks what's behind it: a file's name
and size, a video's title, length and size in the quality you choose, or
a torrent's files, to choose from. Paste several links, and each becomes a
download; that of an album or a playlist brings all of it. Where to save
it and when to start are optional, and "More options" has a speed limit, a
part of a video, a sign-in and a checksum. "Watch without saving it" plays
a video without downloading it.

**An opened download** shows how far it is, where it's from and where it
goes, and each of its files with its own progress. For a torrent `x`
chooses which files to download, also once it's finished; while it runs
`x` ticks them, and `s` applies that.

**Playing.** `o` opens a download in [mpv](https://mpv.io) or, if that's
not found, [VLC](https://www.videolan.org/vlc/) — one of the two must
already be installed (checked on `PATH`, plus VLC's standard Windows
install locations, since its installer doesn't reliably add itself to
`PATH` there); godl doesn't bring either player the way it does
yt-dlp/ffmpeg, since nothing else depends on them. What's **ready** plays
from the disk; a `url`/`social`/`webdav` download that's still on its way
streams straight from its source instead. Either player handles all
three: a `webdav` file's credentials go to mpv as an HTTP header and to
VLC through its own `--http-user`/`--http-pwd`, and a `social` link plays
the way `godl play` plays it, at the download's own quality — mpv follows
the link itself using godl's yt-dlp, while for VLC godl resolves the
direct stream(s) with yt-dlp first. A `torrent` that's still arriving
streams through godl's own loopback server, fetching the pieces the
player needs next first — see `godl torrent` above.

**Watch** (`2`) is the library: what you haven't finished, films, series
by season, music and channels. `o` goes on where you stopped, or with the
next episode, and `u` marks one as watched. `e` corrects a wrong name.
Songs play in the terminal itself, with [mpv](https://mpv.io) doing the
work out of sight, and go on while you're elsewhere; `y` shows the lyrics
as they're sung, `s` shuffles an album and `R` repeats it.

**Following** (`3`): `a` follows a channel, a playlist or a podcast, and
what's new comes by itself, or waits until you say so: `enter` on one, `D`
for all. `i` imports those you're subscribed to at
YouTube, from a file that Google Takeout gives you.

**TV** (`4`): `a` adds the list or login from your TV provider. `enter`
watches a channel, `→` shows its programmes, and `R` records: now, until a
time, or a programme that's still to come.

**Devices** (`5`) has your servers, the folder you share, your other
devices, and how to open godl from away.

**A server** of yours can be WebDAV, FTP or SFTP. `a` adds one with its
address, name, username and password, as `godl connection add` does, and
`d` removes it. In a server's folder `enter` opens a folder, `←` goes back
up, `space` chooses files and folders, and `d` downloads what's chosen,
or the one you're at; `D` downloads the whole folder. `o` plays a file
straight from the server. `/` searches the folder, `t` sorts it by
name, size, date or type, and `F` shows only its videos, only its music
and so on. `V` chooses all that's shown, and `r` looks again at what's in
the folder. Each file or folder becomes a download of its own; a
folder keeps its name and what's in it.

**Sharing a folder** (`h`) is `godl serve` with a form: the folder, who can
open it (with a password, anyone nearby, or only this computer), whether
others can add and delete, the port, and https. Once it's open it shows
the address, the password and a code for a phone's camera, which opens
the folder without typing either. `f` on the folder looks through the
ones there are, and while it's open takes another one, with the address
and the password staying the same. It stays open while you're in the
other sections, marked by a dot beside "Devices"; `x` stops it, and so does
leaving godl, which asks first.

**Your other devices**: `+` connects a godl on another computer or a
phone by a code, and `s` sends it files. `C` on a film or a song plays it
on a TV in your network.

**Settings** (`6`) are the web interface's, and are saved as you change
them. `/` finds one by its name or by what it does. Some of them:

- **Download folder**: where new downloads go. `enter` looks through the
  folders and drives there are: `n` makes a new one, `u` goes back to the
  usual one. `f` does the same on "Save to" when you add a download.
- **At the same time**: how many downloads run at once, of all kinds.
  The others wait, and start by themselves, oldest first.
- **Speed limit**: for everything from links and servers together.
  Torrents share a second limit of the same size, and each video is held
  to it on its own, so with those the total can be higher.
- **Limit for each new download**: for those that aren't given one with
  `-R`/`--limit-rate`, in the same form (`2M`).
- **Try again when one fails**: by itself, after 5 seconds, then 15,
  then 45, and so on up to 5 minutes. **How many times** says when it's
  left alone; `godl retry` starts that count over.
- **Tell me when one is ready**: with a message on the desktop that says
  its size and folder, or why it failed for good (`notify-send` on Linux,
  `osascript` on macOS, the notification area on Windows).
- **Show godl beside the clock**: the [tray icon](#the-system-tray-icon).
- **Sign in to video sites with**: the browser whose sign-in videos are
  downloaded with, see [`godl social`](#godl-social--yt-dlp-supported-sites).
- **Sponsor parts in YouTube videos**: leave them, skip them or cut them
  out, as said there too.
- **Go easy on video sites**: so that they don't take godl for a bot. From
  each site, 2 videos at once, about 10 seconds between them, and 200 in an
  hour, unless you choose otherwise; of long lists one at a time. What
  waits says so, and one you start by hand doesn't wait.
- **The page in a browser**, and **Open it from my other devices** with a
  username, a password and a port: see `godl web` below.
- **TorBox**: its API key, and whether torrents go through it.

### `godl web` — the web interface

Everything the terminal does, in a window of its own and in four sections:
Downloads, Watch, Devices and Settings — plus a video player built into
the page.

It's one page for every screen, and also what the Android app shows. On a
phone the sections sit along the bottom, within reach of a thumb; on a
computer they're at the side, and a download opens beside the list. It
follows the device's light or dark setting. The water is what arrives: its
surface moves with the speed of everything together, and each download
fills up as it comes in.

- **Adding.** Paste a link anywhere on the page, or drop a link or a
  `.torrent` file on it. Before anything is downloaded, godl looks at the
  link and shows its name and size, for a video its picture, title and
  length, and for a torrent its files, to choose from.
- **Pausing.** The button beside the speed pauses everything and resumes
  it. A download that waits for its turn can be started right away.
- **When.** *Only at set times* and, on a phone, *Only over Wi-Fi* keep
  downloads waiting until then; each new one can have a time of its own.
  What waits says why, and can be started anyway. The set times can be for
  some days only: 11 PM to 7 AM on Fridays goes on into Saturday.
  *Slower at certain times* holds everything to a limit of its own
  meanwhile; a video keeps to the one there was when it started.
- **Once it's here.** ZIP, RAR and 7z files can be unpacked, and each kind
  of file put in a folder of its own. Both are off until you turn them on.
  Archives with a password are tried with those you saved, or ask for it.
- **Library.** *Watch* begins with what you haven't finished and what's
  here: films, series by season and episode, music and channels, named by
  their files. A wrong name can be corrected. What was watched to the end
  is marked, and the next episode offered. Pictures are frames of the
  films themselves; only if you say so, godl looks posters and episode
  names up at TVmaze, and at TMDB with a key of your own.
- **Search.** One search finds films, songs, files, channels, TV and what's
  still on its way: the magnifier in *Watch*, `/` there, or *Search
  everything* under the search in *Downloads*.
- **Room on the disk.** Downloads wait rather than leave less than 2 GiB
  free, or as much as you say, and go on once there's room. *Make room*
  shows what takes the most, to tick what can go.
- **Watched videos** can be deleted some days later. You're told the day
  before, and can keep any. What you half watched, moved or share stays.
  On a computer they go to the Recycle Bin or Trash, and stay if their
  drive has none; on a phone they're deleted. *Make room* always deletes
  for good, as the bin would take up as much.
- **How much was downloaded** is counted by week and month, on your own
  device only.
- **Proxy.** HTTP, HTTPS or SOCKS5 (`socks5h://` has it look names up),
  with a login if it needs one, for everything or for the sites you name.
  What's on your own network never goes through it. Torrents only go
  through SOCKS5, and then without DHT and UDP trackers; with another
  proxy for everything they wait rather than go around it. With none set,
  `HTTPS_PROXY` and the like count as before.
- **Saved where you are.** On a phone or a computer without godl, *Save to
  device* on a finished download puts it on that device: several files as
  one zip, or a single one by pressing it in the list. *Save it
  on this device too* in the settings has the browser save what you started
  there as soon as it's ready, while the page is open. It's each browser's
  own choice, and off until you turn it on.
- **What's new.** A dot marks what has arrived and hasn't been opened yet.
  *Mark all as seen*, in the list's menu, takes them all off.
- **Films** go on where you stopped, on whichever device you open them.
- **Speed.** Films play at a quarter of their speed up to 4×, with voices at
  their own pitch. The next episode goes on like that; songs don't.
- **Shuffle and repeat** for the songs of an album or a folder.
- **On the TV.** The player hands what it plays to a smart TV or a
  Chromecast on the same network, and is its remote then. What the TV
  can't play is converted by ffmpeg on the way (in the Android app only
  the sound is, as its ffmpeg has no encoder for pictures).
- **Old videos on a phone.** AVI (DivX, Xvid), WMV, FLV, MPEG-1 and -2 and
  the like, which no phone's browser shows, are decoded in the page by the
  phone apps, with FFmpeg as WebAssembly. If a film is too much for the
  phone, godl says so and offers to hand it to another app.
- **Live TV.** Channels from your own provider's M3U playlist or Xtream
  login, with an XMLTV programme guide, favourites and recording. A
  playlist's link pasted under *Add a download* is recognised, and its
  channels added here. godl comes without any channels.
- **Your other devices.** Two godls on one network, connected once by
  comparing a number on both, send each other files and links directly,
  over TLS with each other's keys pinned. It's off until you turn it on.
- **The browser button.** An extension for Chrome, Edge and Firefox
  ([`extension/`](extension)) that adds downloads from any page. The page
  hands it out under *Devices*, one file for Chrome and Edge and one for
  Firefox, with the steps to install it. It can also offer to take over
  downloads of more than 20 MB that the browser starts, once you turn that
  on in it: it asks each time, or always or never for a site, and the
  browser only stops once godl has checked that it gets the same file.
- **Magnet links and .torrent files** can open in godl, on Windows and
  Linux: a switch under *Settings*, *On this computer*. It never takes
  them from another program without asking, and gives them back.
- **Sharing.** A shared folder comes with a code: another phone only has to
  point its camera at it (see [`godl serve`](#godl-serve--share-a-local-folder-over-httpswebdav)).
- **Keys.** `/` searches, and the player takes the usual ones (space,
  arrows, `f`, `m`, and `<` `>` for the speed).

```sh
godl web                                  # turn it on if needed, and open its window
godl web --browser                        # open it as a browser tab instead
godl web --network --username alice --https   # ...encrypted, for phones
godl web --off                            # turn it off
godl web --network --username alice       # also from your phone/other computers (asks for a password)
godl web --local                          # back to this machine only
```

**Its own window.** `godl web` opens with no tabs and no address bar,
and its own entry in the dock or taskbar. That window comes from a
Chromium-family browser (Chrome, Edge, Chromium, Brave, Vivaldi) in app
mode, which is why it may not be the browser you have set as default —
godl asks for a window, and only those can give one. There is no
embedded browser inside godl: shipping one would mean a WebKitGTK
dependency on Linux, and godl would stop being a single file you can
download and run. Where no such browser exists —
a Mac with only Safari, say — it opens as an ordinary tab, which is
what godl did everywhere before 0.9.2.

You can also **install it as an app**: in the page's address bar (or
its ⋮ menu) choose *Install godl*, and it gets a permanent window and a
launcher entry of its own, which survives without `godl web` being run
again.

It's **off by default**. When on, godl's background daemon serves it
(port 8787, `--port` to change), so it stays available after the
command returns and after a restart — "The page in a browser" in the
terminal's settings, or "Turn this page off" in its own, switches it too.
While it's off nothing is listening and nothing runs for it.

**Who can use it.** By default only this machine: the page is served on
`127.0.0.1`, and `godl web` opens it with a private token (stored in
godl's data directory, readable only by you) that the browser then
keeps as a cookie for 30 days — long enough that godl installed as an
app still opens when launched from the dock, which happens without a
token in the address — loopback alone isn't enough, since other users of
the machine and other websites can reach a loopback port. With
`--network` it's served on every interface and every device signs in
with the username and password you set; godl refuses network mode
without both.

**Encrypting it (`--https`).** Over the network the sign-in is HTTP
Basic, which puts the username and password in a header in the clear
— readable by anything else on the same Wi-Fi. `godl web --network
--https` serves TLS instead, with a certificate godl generates itself
and keeps in its data directory.

Being self-signed, no device trusts it until you say so, and until
then the page will not load there at all. godl prints a link to the
certificate (`https://<address>:<port>/godl.crt`, which is served
without a sign-in because a phone has to fetch it *before* it can get
in) — open that on the device and install it. On Android, Settings and
then a search for "CA certificate". Doing that is also what makes
Chrome offer to install the interface as an app, since the page then
counts as secure.

`--https` applies to `--network` only. On the machine running godl the
address is `127.0.0.1`, which browsers already treat as secure, and a
self-signed certificate there would buy a warning and nothing else.
The certificate is replaced automatically when it nears expiry or when
the machine gains an address it doesn't cover, so moving a laptop
between networks doesn't break it — though a device that trusted the
old one has to trust the new one. Either way it only answers to an IP address or
`localhost` in the address bar and refuses requests sent by other
websites. Network mode is plain http, like `godl serve` — use it on a
home network you trust, not across the internet.

**Away from home.** *Settings → Use it away from home* leads through
three steps, each of which ticks itself: Tailscale on this computer,
Tailscale on the phone, and godl open to your other devices. It ends
with a code for the phone's camera. Tailscale is a separate app from
another company, free for personal use, that connects your own devices
to each other: the router needs no open port, and it encrypts what
goes between them. godl only asks it how things are (`tailscale status
--json`) and never changes its settings. Besides IP addresses and
`localhost`, network mode then answers to the one name Tailscale gives
this computer (`<name>.<network>.ts.net`), still with the password, and
to no other name.

**The player** plays finished downloads, torrents that are still
downloading (the pieces you're watching are fetched first), files on a
WebDAV server, and web links (YouTube and other yt-dlp sites) without
saving anything — with a menu of the audio languages the file or site
offers, and subtitles. godl never re-encodes the picture: files the
browser can read as they are are handed to it directly; anything else
(an MKV, a choice of audio track, a web link) is repackaged on the fly
by godl's own ffmpeg — picture copied, sound converted to AAC only when
it isn't already — and streamed straight to the page with no temporary
files. Changing language or seeking restarts that stream at the current
position. Sound that browsers don't know (APE, WavPack, TTA, DTS, Dolby,
WMA, AMR, DSD, Musepack) becomes AAC the same way, on a computer and in
the Android app. Sites that slow down long downloads (YouTube) are fetched in
10 MB pieces, as yt-dlp does, so playback stays well ahead. If a site
asks you to sign in (YouTube's "confirm you're not a bot"), enter the
browser you're signed in with under *Just watch* — its login is read on
the godl machine by yt-dlp, the same as `--cookies-from-browser`.

When the browser can't decode the picture (HEVC in some browsers, old
AVI files), godl converts it as you watch, to H.264 at up to 1080p. That
takes a computer that can keep up, so it does one film at a time, or two
on one with eight cores or more; the phone apps don't convert. Safari on
an iPhone, iPad or Mac gets the same films, MKV included, as HLS: the
picture is copied where Safari knows it, and nothing is written to disk.
Or play it elsewhere: there's an **address** to paste into VLC or another
app (the original file, with every language and subtitle in it; for a web
link, a Matroska stream carrying every audio language) and a **download**
button. Those links work for 12 hours.

A film goes on in a **small window** (picture-in-picture) while you do
something else, and as sound alone in the background, with the title and
buttons wherever your system has them for what's playing: the lock
screen, a headset, the keyboard's media keys. In the Android app the
small window comes by itself when you leave a film that's playing.

It's a control panel, not part of the download path: with nobody
looking at the page it does no work at all, one shared feed serves
every open tab, and a video playing in it costs one ffmpeg process
copying data, capped at a few at a time — more only while it converts.

### The system tray icon

The daemon puts an icon in the notification area whenever it runs — on
Windows, Linux and macOS — so a background download manager is
something you can see and control, not an invisible process. There is
nothing to enable. A dot on the icon means something is on the way.

```
  2 on the way · 4.1 MiB/s
  ─────────────────────────
  Open godl                  ← the web interface
  Pause all
  Resume all
  ─────────────────────────
  Check for updates
  Quit godl
```

The first line is live, and what wouldn't do anything right now is grey.
**Check for updates** installs a newer godl and restarts into it, with
downloads carrying on from where they were; a desktop notification says
how it went. Between that and the web interface, the tray reaches
everything godl does without a terminal.

Turn it off in Settings ("Show godl beside the clock"), which works at
once, or set `GODL_NO_TRAY=1` where there is no database to configure.
It is skipped automatically where there is nowhere to show one — no
desktop session, or a desktop with no tray host — so nothing changes for
headless use.

`godl tray` runs one by hand; that icon outlives the daemon, and *Open
godl* in its menu starts it again. `godl tray --install-autostart` registers it at
login. Only one icon ever shows: whichever tray gets there first holds
it and the others stand down.

### `godl desktop` — the application menu entry

Puts godl in your system's application menu with its icon, so it can be
launched like any other app. Searching "godl" in the launcher opens the
web interface.

```sh
godl desktop install
godl desktop remove
godl desktop status
```

What that writes depends on the system:

| | |
|---|---|
| **Linux** | a `.desktop` entry plus hicolor icons at every standard size and a scalable SVG, under `~/.local/share` |
| **Windows** | a Start Menu shortcut under your own profile, taking its icon from `godl.exe`'s own resources |
| **macOS** | a `godl.app` bundle in `~/Applications`, with an `.icns` |

All three are per-user: no administrator rights, nothing outside your
own account.

Most installs do this for you — the `.deb` and `.rpm` ship the Linux
files system-wide, and the Windows installer adds the Start Menu
shortcut. Use the command when godl came from a raw binary or
`install.sh`, on macOS, or to point an existing entry at a binary you
have since moved.

### `godl backup` / `godl restore` — one file to move or keep

```sh
godl backup                          # godl-backup-<date>.godl, in this folder
godl backup --with-passwords         # locked with a password it asks for
godl backup --only settings,follows  # or history, servers
godl restore my.godl                 # says what's in it, and asks first
```

The web page has the same under *Settings → Back up and move*. The file
holds the settings, the channels you follow and which of their videos
aren't new, the list of downloads with where you left each film, and
your saved servers and TV channels — not the downloaded files, and not
the devices you connected, which you connect anew.

Passwords, keys and sign-ins are left out, and godl lists what you'll
have to type in again. With `--with-passwords` they go in, and the file
is encrypted (XChaCha20-Poly1305, with a key made from your password by
Argon2id). Nobody can open it without that password.

Loading adds to what's there. Only the settings replace yours, if you
say so, and only another question lets passwords in the file replace
those you have. Folders that don't exist on the new computer become its
usual one, unfinished downloads come in paused, and whatever is in the
file is checked as if you had typed it: it can't open godl to other
devices, or point it at its own private folder.

### `godl update` — update everything godl manages, including itself

After an update, the background daemon from the old version is replaced
automatically the next time any godl command runs (its downloads carry
on in the new one). `godl restart` does the same by hand.

Forces an immediate check for a newer yt-dlp/ffmpeg/gallery-dl build (godl checks
on its own too — see `godl social` above) *and* a newer godl release,
updating whichever it finds:

```sh
godl update
```

Self-update downloads and verifies the platform's raw release binary
(the same sha256-against-GitHub's-own-digest check described in
`src/ghrelease.rs`) and swaps it in for the currently
running one — safe to do even while other godl commands are running,
since replacing the file at a path doesn't disturb whatever already
has it open; only the *next* invocation sees the new binary. This only
works where there's a raw binary to swap in, though:

- **Windows** gets the new installer (`godl-setup-<version>.exe`), checked
  the same way, and runs it over the one that's there. A godl that the
  installer didn't put there is left alone.
- **Installed from the `.rpm`** (Fedora/RHEL) updates through the
  package manager rather than by swapping the file: rpm owns
  `/usr/bin/godl`, and self-replacing it would desync the package
  database from what's actually on disk. `godl update` downloads and
  verifies the release's `.rpm` the same way, then runs
  `sudo dnf install` on it (`rpm -U` where there's no `dnf`), so expect
  a sudo password prompt.
- **Installed from the `.deb`** (Debian/Ubuntu) is left alone for the
  same reason, with no automatic path yet: run
  `sudo apt update && sudo apt upgrade` instead.
- **The Android app** has no need of the command, it
  [updates itself](#android).
- Any other platform without a published raw binary falls back to
  pointing you at the Releases page too. The ones that do have one are
  listed in `RAW` in `src/selfupdate.rs`, which a test checks
  against the build scripts so the two cannot drift — that drift is
  what once left every Intel Mac being told no update existed.

`godl update` prints which of these applies rather than silently doing
nothing.

The page has it too: **Settings → Updates** says whether there's a newer
godl, looking once a day while it's open, and **Update** installs it and
restarts into it. Where a package takes a password, it links to the
release instead.

## How the code is laid out

godl runs as two processes: the `godl` binary you type commands into,
and a background daemon it starts on first use that owns every job's
lifetime — so downloads keep running after the terminal closes. They
talk over a Unix socket (newline-delimited JSON; see
`src/daemon/protocol.rs`), on Windows too.

```
src/
  main.rs          → cmd::main()
  cmd/             the command line (clap) and its plain output only
  tui/             the terminal dashboard (ratatui)
  tray/            the tray icon: over D-Bus on Linux (ksni), native on
                   Windows and macOS (tray-icon)
  webui/ guide     the web interface and the user guide, pages included
  water.css        what the guide and a shared folder's page look like
  daemon/          the background daemon: job lifecycle, scheduling,
                   settings, and the socket protocol
  store            sqlite persistence for jobs and settings
  downloader/      chunked HTTP(S) transfers, resume, checksums
  torrent/         BitTorrent, on librqbit: file selection, seeding
                   stats, readers for streaming
  ytdlp ffmpeg     the yt-dlp and ffmpeg binaries godl manages, or
                   finds installed where it has none to manage
  gallerydl        the same for gallery-dl, which finds a post's pictures
  android          what the Android app (android/) calls
  messages         what that app's notifications say
  cast/            finding TVs and playing on them: UPnP and Chromecast
  iptv/            TV channels: playlists, logins, the programme guide
  devices/         sending to one's other devices, and the browser button
  follow           channels and playlists that are followed
  feed takeout     RSS and Atom feeds, and exports from Google Takeout
  song lyrics      what's written into the file of a song, and its lyrics
  songs            an album's or playlist's folder and its playlist file
  backup           a backup's format and its lock; what goes in one is in
                   daemon/backup/sections.rs
  tailscale        whether Tailscale runs here, and what it calls this
                   computer
  unpack kinds     ZIP, RAR and 7z, and which folder a file belongs in
  webdav/          WebDAV client: PROPFIND, recursive walk, download
  folders          which folders there are, for choosing one; drives that
                   come and go; what is never shared
  fileserver       `godl serve` — the other direction: serve a local
                   directory over HTTP(S) and WebDAV, with a page for it
  connections      saved WebDAV connection profiles
  httpx            HTTP clients, with the timeouts and pooling that
                   transfers and metadata fetches each need
  reqhdr           a job's extra headers and cookies.txt cookies,
                   matched to each request's URL
  desktop autostart      the application menu and the login entry
  selfupdate ghrelease   `godl update`
  remote           FTP, FTPS and SFTP links, and their logins
  series           links with a range in them
  telegram         a bot that sends files to its owner; when it does is in
                   daemon/telegram.rs
  sponsor          sponsor parts in YouTube videos: SponsorBlock, and the
                   script that has mpv skip them
  bin_it           deleting into the Recycle Bin or Trash
  openwith show    magnet links opening in godl, and "Show in folder"
  format social urlname paths limiter mpv notify …
installer/         godl-setup.exe
extension/         the browser button
build.rs           the icon and version inside the Windows programs
vendor/            two dependencies with changes they need; see their GODL.md
tests/             the built binary, end to end
```

The dependency direction is one-way: **the front ends (`cmd`, `tui`,
`tray`, `webui`) → everything else**, and nothing else imports a front
end but the daemon, which serves the web interface. `tui` exposes
exactly one function, `tui::run()`. That's what keeps a further front
end a matter of adding a sibling module that drives the same daemon
client and the same `format` helpers, rather than untangling the
terminal UI from the core first.

## Building from source

```sh
cargo build --release      # target/release/godl
cargo test
```

Requires [Rust](https://rustup.rs) 1.93+ and a C compiler, for sqlite
and the TLS library.

To build every release artifact (binaries for each platform, the
Windows installer, the `.deb`s, and the `.rpm`s) into `dist/`, on a
Linux machine:

```sh
pip install -r scripts/requirements.txt     # Zig and cargo-zigbuild
sudo apt install fakeroot dpkg-dev rpm      # for the packages
./scripts/build-all.sh
```

Zig stands in for a C cross-compiler and linker for every one of those
targets. The Linux binaries are static, against musl, which is what
lets them run on any distribution and under Termux.

The macOS binaries are built separately, **on a Mac**, because linking
them takes Apple's SDK:

```sh
./scripts/build-darwin.sh
```

CI builds both halves on every PR, and runs the tests on Linux, macOS
and Windows. The version is the one in `Cargo.toml`; raising it on
master is what publishes a release. That doesn't wait for a Mac, as
GitHub sometimes has none free: the macOS binaries are added to the
release once they're built and tested there. If they weren't, *Re-run
failed jobs* on the release workflow tries again, or build them on your
own Mac with the script above and add them with
`gh release upload v<version> dist/godl-*-darwin-*`.

### Building the Android app

```sh
ANDROID_HOME=… ANDROID_NDK_HOME=… ./scripts/build-android.sh
```

The app is `android/`: a window (`MainActivity`) on the web interface, a
service (`DaemonService`) that keeps the process alive while there are
downloads, and shows the notifications, one that does so for what's playing
(`PlayService`), and what gets the app's own new versions from the Releases
page (`Updates`). godl itself is a library in it,
entered through `src/android.rs`. It's built with the SDK's own tools,
without Gradle.

For video sites it also needs Python, ffmpeg and a JavaScript engine, as
Android has none and runs only programs that came with an app.
`scripts/android-parts.sh` fetches their sources, or for Python a build
for Android, checks them against the checksums in it, and builds what the
app uses of them. yt-dlp itself is fetched and updated by godl, as it is
everywhere; `android/python/launch.py` runs it. Licences are in
[`android/licences.txt`](android/licences.txt), and complete in the app's
package.

#### The key of the Android app

Android only updates an app from one signed with the same key. Make one
once, and keep it safe — without it nobody who has the app can update:

```sh
keytool -genkeypair -keystore godl.keystore -alias godl -keyalg RSA -keysize 4096 -validity 20000
echo "PASSWORD:$(base64 -w0 godl.keystore)"   # with the password you chose
```

The line this prints is the key as `./scripts/sign-android.sh` takes it, in
`ANDROID_KEY`. The script signs what the one above has built, which until
then has a throwaway key and `-debug` in its name.

For releases, add that line as a secret named `ANDROID_KEY` under
*Settings → Secrets and variables → Actions*. Until it's there, the release
workflow fails at the Android app and releases the rest. *Re-run failed
jobs* then adds the app to that release.

See `scripts/` for the individual build/install/uninstall scripts.

Every icon is drawn by `scripts/icons.py`, which needs `cargo install
resvg`. Run it after changing a shape, and commit what it makes; the
Android ones in `android/res` have the same shapes, written by hand.

## License

[MIT](LICENSE). The pages are set in Google Sans Flex, under the SIL Open
Font License, with pictograms from Material Symbols, under the Apache
License ([both in full](src/webui/static/licenses.txt)). The Android app
comes with other programs, under [their own
licences](android/licences.txt). yt-dlp, ffmpeg and gallery-dl (GPL-2.0)
are separate programs that godl fetches from their makers and starts.
