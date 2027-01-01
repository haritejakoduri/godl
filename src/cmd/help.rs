//! The long help texts.

pub const ROOT: &str = r#"godl downloads direct HTTP(S) links, torrents, yt-dlp-supported
social/media links, and files/folders from WebDAV servers, through a
background daemon, so jobs keep running after you close the terminal.

Run "godl" with no arguments for a live TUI dashboard (start new
downloads, track progress), or use the pause/resume/retry/cancel/
remove/list subcommands to script it.

New here? "godl guide" opens an illustrated tour of everything godl
can do."#;

pub const SOCIAL: &str = r#"Download from a social/media site via yt-dlp.

Like url and torrent jobs, this starts in the background and returns
immediately — track it with "godl status" (live progress bar, speed,
ETA) or "godl list". Pass --wait to instead stay attached and stream
yt-dlp's own output live, the way url/torrent don't.

Picking a video/audio resolution — easiest via a named preset with
-p/--preset (see "godl social --list-presets" for the full list):

  godl social <link>                 # best combined quality (default)
  godl social <link> -p 1080p        # cap at 1080p, best audio
  godl social <link> -p 720p         # cap at 720p, best audio
  godl social <link> -p worst        # lowest quality (quick preview/test)
  godl social <link> -p audio        # audio only, best available quality

Or, for full control, pass a yt-dlp format selector directly with
-f/--format instead (not together with -p):

  godl social <link> -f "bv*+ba"                              # best video + best audio, merged (needs ffmpeg — auto-installed)
  godl social <link> -f "bv*[height<=1080]+ba"                # cap at 1080p, best audio
  godl social <link> -f "bv*[height<=720]+ba/b[height<=720]"  # 720p, falling back to a combined stream if separate ones aren't available

Not sure which resolutions/formats exist for a given link? List them
first without downloading anything:

  godl social <link> --list-formats

then pass whichever format code or filter you want via -f.

With -p audio, an album or a playlist gets a folder of its own, with an
.m3u8 playlist of its songs, and songs are saved with their lyrics, which
are looked up at LRCLIB. "Save lyrics with songs" in the settings turns
that off.

Login-only, private or age-restricted videos usually just need your
browser's cookies:

  godl social <link> --cookies-from-browser firefox
  godl social <link> --cookies cookies.txt

Skip or cut out sponsor parts in YouTube videos, which the free
SponsorBlock service knows (for all of them: in the settings):

  godl social <link> --sponsors skip   # or cut, or off

Several links at once, one job each:

  godl social -i links.txt -p 720p

godl downloads yt-dlp from its GitHub releases the first time it's
needed, and keeps it current (saved under godl's data dir) — no separate
install step required. Same goes for ffmpeg, needed to merge
separately-downloaded video+audio streams. Where there's no build of one
for your machine, godl uses the one you have installed."#;

pub const TORRENT: &str = r#"Download via BitTorrent, from a magnet link, a .torrent file or a link
to one.

Pick only some of a torrent's files — list them first, then pass their
numbers, ranges or glob patterns to --files:

  godl torrent <magnet> --list-files
  godl torrent <magnet> --files 2,5-7
  godl torrent <magnet> --files "*.mkv"

Keep sharing after the download finishes until a ratio or a time limit
is reached, whichever comes first:

  godl torrent <magnet> --seed-ratio 1.5
  godl torrent <magnet> --seed-time 2h

Send it through TorBox (torbox.app) instead: TorBox downloads the
torrent on its servers, then godl fetches the files from TorBox over a
fast direct connection. Set your TorBox API key in Settings ("s" in
"godl status", or the web interface) first:

  godl torrent <magnet> --torbox

With "Fetch torrents through TorBox" on, --p2p sends one past TorBox.

Only store it in your TorBox account, and nothing on this device. It
stays there until you delete it. "godl download-here <job-id>" fetches it
later:

  godl torrent <magnet> --torbox-only

Watch it while it downloads with "godl stream <job-id>" (or "o" in
"godl status")."#;

pub const STREAM: &str = r#"Play a torrent job in mpv (or VLC) while it's still downloading.

godl prioritizes the pieces the player is about to read, including
after a seek, so playback starts within seconds instead of waiting for
the whole file. With several files in the torrent it picks the largest
video/audio file; choose another with --file (numbered as in
"godl torrent --list-files"). A finished job plays from disk.

  godl stream 1a2b3c4d
  godl stream 1a2b3c4d --file 3
  godl stream 1a2b3c4d --url     # just print the URL, for another player"#;

pub const PLAY: &str = r#"Stream a yt-dlp-supported link (YouTube and the like) straight in
mpv, or VLC if mpv isn't installed — no job, nothing saved to disk.
One of the two players has to be installed already; godl supplies its
own yt-dlp to resolve the link.

Quality works like "godl social": a preset with -p/--preset (see
"godl social --list-presets"), or a yt-dlp format selector with
-f/--format.

  godl play <link>              # best quality
  godl play <link> -p 720p      # cap at 720p
  godl play <link> -p audio     # audio only

To keep the file as well, use "godl social" — pressing "o" on the job
in "godl status" plays it while it downloads."#;

pub const GUIDE: &str = r#"Open godl's user guide — what it can do and the commands for each
task, on one page — in your browser. The guide is built into godl, so
this works offline.

  godl guide                  # open it
  godl guide -o guide.html    # save it as a file instead

The page is served from this machine only (127.0.0.1) for as long as
the command runs, rather than opened as a file: sandboxed browsers
(Snap, Flatpak) often can't read files outside a few folders. Press
Ctrl+C once the page has loaded."#;

pub const WEB: &str = r#"godl's web interface does everything the terminal dashboard does:
start and manage downloads, pick a torrent's files, browse WebDAV
servers, share a folder, change settings, and watch videos in the page
with a choice of audio language.

It opens in a window of its own — no tabs, no address bar, its own icon
in the dock or taskbar. That window comes from a Chromium-family
browser (Chrome, Edge, Chromium, Brave, Vivaldi) running in app mode,
which is why it may not be the browser you have set as default. Where
there is no such browser — a Mac with only Safari, say — it opens as an
ordinary tab instead, and --browser asks for that on purpose.

It is off until you turn it on, and is served by godl's background
daemon, so it stays available after this command returns.

  godl web                  # turn it on if needed, and open its window
  godl web --browser        # open it as a browser tab instead
  godl web --off            # turn it off

By default only this machine can reach it. To use it from a phone or
another computer on your network, give it a username and password:

  godl web --network --username alice    # asks for a password
  godl web --local                       # back to this machine only

Over the network it is plain http, like "godl serve": fine on your own
home network, not for the open internet."#;

pub const WEBDAV: &str = r#"Downloads from a WebDAV server using credentials saved with
"godl connection add". If <remote-path> is a file, just that file is
downloaded; if it's a folder, the whole folder is downloaded
recursively, preserving its directory structure under -o."#;

pub const SERVE: &str = r#"Serves a local directory over HTTP(S): a full WebDAV endpoint at
/dav/ (so Windows Explorer, macOS Finder, Linux's file manager, rclone,
or godl's own "godl connection add" + TUI browser can mount or browse
it — including bulk multi-file download the same way as any other
WebDAV connection), plus a page at / for any browser: to look through
the folder, play what's in it, and download all of it or only what's
ticked as one zip, without mounting anything. In a terminal it also
shows a code that opens this page on another phone, password and all.

Read-only by default — pass --allow-write to let others add files and
delete them, on that page or over WebDAV. Refuses to start on a
non-loopback address without a password (any username will do, unless
you give one) or an explicit --insecure-no-auth, since anyone who can
reach the address can otherwise download everything under <dir>.
A whole drive or your home folder is only shared with --whole. The
folder godl keeps its own things in, passwords too, never is.

  godl serve ~/Public -p 8080 --username alice
  godl serve ~/Public --self-signed --username alice   # https://, untrusted cert
  godl serve ~/Public --host 127.0.0.1                 # this machine only, no auth needed"#;

pub const REMOVE: &str = r#"Remove a job from the list. Stops it first if it's still active/queued.

By default only the list entry goes away — the downloaded (or
partially downloaded) file is left on disk. Pass --purge to also
delete it: it goes to the Recycle Bin or Trash, from where it can be had
back. Where there is none, such as on a network drive, you're asked
first; --yes answers that. What is only half there goes directly. For url jobs that's the exact output file; for
torrent/social jobs, godl deletes the specific file(s) it resolved
during the download, not the whole -o directory (which usually holds
other things too)."#;

pub const RENAME: &str = r#"Rename a download, and its file or folder with it.

One that's waiting, paused or finished is renamed at once. While it's
running, the new name is for when it's here. The file keeps its extension
unless you give it another, and no other file is ever replaced. A torrent
that's still uploading has to keep its name, for the others to find it."#;

pub const NEW_LINK: &str = r#"Have a download that failed or was paused part way go on from a fresh
link to the same file, such as when the old one has expired.

It goes on only if the server can send the rest of a file and it's the
same one, going by its size and by what's here already. Otherwise it says
why, and asks before it starts over."#;

pub const TRUST: &str = r#"Every SFTP server has a key that nobody else has. godl remembers it from
the first time, and refuses to send your password to a server that shows
another one: it could be somebody else's in between.

If whoever runs the server says that its key was changed, this accepts
the new one."#;

pub const WHEN_DONE: &str = r#"Put this computer to sleep, or shut it down, once every download is done.

It's for this time only: a restart forgets it, and so does it once it has
happened. There's a minute to stop it, on godl's page or with
"godl when-done nothing". Downloads that failed and are tried again by
themselves are waited for; torrents that only upload aren't."#;

pub const OPEN: &str = r#"Open godl's page with a magnet link or a .torrent file filled in. There
you choose its files and where it goes, and nothing is downloaded before
that. To have these open in godl from any program, turn that on in the
page's settings, under "On this computer"."#;

pub const UPDATE: &str = r#"godl normally checks for a newer yt-dlp build at most once a day (and
ffmpeg once a week) automatically, the next time either is needed —
this forces that check immediately instead of waiting. Try this first
if "godl social" starts failing: YouTube and other sites change often
enough that yt-dlp needs to keep up, and a stale bundled copy is the
most common cause.

godl always installs and maintains its own copy of yt-dlp/ffmpeg
(under its data dir), never a system install on PATH, so this always
checks the copy godl itself is actually using.

This also checks for a newer godl release and updates the running
binary in place, on Linux and macOS. On Windows it runs the new
installer for you. A godl installed from the .rpm package is upgraded
through dnf instead (it asks for your sudo password). Everywhere else
(a godl installed via apt, or another platform entirely) it tells you
where to get the update instead of trying to replace anything itself.
The page's settings have the same under "Updates"."#;

pub const RESTART: &str = r#"Restart godl's background daemon.

Downloads that were running carry on from where they were once it's
back. godl does this by itself after an update, the next time you run
any command; this is for doing it by hand."#;

pub const TRAY: &str = r#"Show a system tray icon for godl's background daemon.

The daemon already does this for itself: it puts an icon up when it
starts, so you normally never need this command. Turn that off in
Settings ("Show godl beside the clock") if you would rather it didn't.

Run by hand, this shows an icon that outlives the daemon, and "Open
godl" in its menu starts it again — useful if you turned the automatic
one off, or want an icon up before any download exists.

The menu says what the daemon is doing. It opens the web interface,
pauses or resumes everything, checks for updates and stops the daemon.
A dot on the icon means something is on the way."#;

pub const DESKTOP: &str = r#"Add godl to your system's application menu, with its icon.

  godl desktop install
  godl desktop remove
  godl desktop status

What that means depends on the system:

  Linux     a .desktop entry and hicolor icons under ~/.local/share
  Windows   a Start Menu shortcut under your own profile
  macOS     a godl.app bundle in ~/Applications

All of them are per-user, so no administrator rights are needed and
nothing outside your own account is touched. Opening the entry starts
godl's web interface.

The .deb and .rpm already do the Linux half at install time, and the
Windows installer does the Start Menu shortcut. Use this when godl came
from a raw binary, or to point an existing entry at a binary you have
since moved."#;

pub const FOLLOW: &str = r#"Follows channels and playlists: godl looks for new videos every few
hours, for as long as its background daemon runs, and downloads them
like any other. Videos from before you followed are left alone.

  godl follow add https://www.youtube.com/@name -p 1080p
  godl follow add <link> --keep 10      # older ones are deleted by themselves
  godl follow list                      # who you follow, and what's new
  godl follow check                     # look now
  godl follow set <name> --download no  # only list what's new
  godl follow set <name> -o ~/Diaries   # save its videos there from now on
  godl follow pause <name>              # for a while; all without a name
  godl follow resume <name>             # catches up; not with --from-now
  godl follow remove <name>             # its videos stay
  godl follow add <feed> --with desktop # a podcast, or a feed of torrents
  godl follow import takeout.zip --list # what's in an export from YouTube"#;

pub const FOLLOW_IMPORT: &str = r#"Follows channels out of an export from Google Takeout, and downloads
playlists out of it. Order one at takeout.google.com: only "YouTube" is
needed, with subscriptions and playlists. Pass the .zip as it came, or
the .csv files in it.

  godl follow import takeout.zip --list
  godl follow import takeout.zip --only "Kitchen Diaries" --only "Slow Trains"
  godl follow import takeout.zip --all -p 1080p --keep 10

Nothing is done without --all or --only. --all follows every channel;
a playlist is only downloaded if --only names it. Of the channels only
new videos are downloaded."#;

pub const TELEGRAM: &str = r#"Sends what you download to your own Telegram, where you can watch it on
any device. A bot of yours does that, and posts to a private channel of
yours or to your chat with it. A file may have up to 2 GB.

  godl telegram connect             # asks for the bot, and says what to do
  godl telegram connect --again     # the same bot, another channel
  godl telegram send 1a2b3c4d
  godl telegram off

Videos of the channels you follow are sent by themselves from then on. In
the settings that can be everything you download, or nothing, and "godl
follow set <name> --telegram no" leaves one channel out."#;

pub const BACKUP: &str = r#"Saves godl's settings, the channels you follow, the list of downloads
with where you left each film, and your saved servers and TV channels to
one file, for another computer or in case this one breaks. The files you
downloaded aren't in it.

  godl backup                       # godl-backup-<date>.godl, here
  godl backup ~/Documents/my.godl
  godl backup --with-passwords      # asks for a password to lock it with
  godl backup --only settings,follows

Passwords, keys and sign-ins are left out unless you say
--with-passwords. The file is then encrypted, and of no use without its
password: nobody can get it back for you."#;

pub const RESTORE: &str = r#"Loads a backup. It says what's in the file and asks before it changes
anything.

  godl restore my.godl
  godl restore my.godl --only follows
  godl restore my.godl --yes --replace-settings --with-passwords

Channels, downloads and servers are added to those here; only settings,
and passwords if you want them, replace what's here. Folders that aren't
on this computer become its usual one, and unfinished downloads come in
paused. A backup never opens godl to other devices."#;

pub const FOLLOW_ADD: &str = r#"Follows the channel or playlist a link is to. With the link of a video
it's the channel that has it. What's there already is left alone; to
have that too, download the link with "godl social".

--keep only ever deletes videos that godl downloaded for this channel:
never one you've moved, taken off the list, or are half-way through."#;

pub const CONNECTION_ADD: &str = r#"Saves a named WebDAV connection so "godl webdav <name> <remote-path>"
can download from it without re-entering credentials every time.

Credentials are stored under godl's data directory (~/.local/share/godl
by default), in a file only your user account can read. Running this
again with an existing name overwrites that connection's settings."#;
