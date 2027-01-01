'use strict';

// Playing on while something else is looked at: in a small window over it,
// or as sound alone behind it. A browser has both itself and wants to be
// told what's playing, and so has an iPhone's web view: there the app only
// hears that something is. In the Android app they're the app's to do, see
// PlayService.java: it hears from here how it stands, and asks for what its
// message, its small window or a headset's buttons were used for.

const tab = navigator.mediaSession && window.MediaMetadata ? navigator.mediaSession : null;
let appShrinks = false;   // whether the phone has small windows

const appleWindow = () => !!video.webkitSupportsPresentationMode && video.webkitSupportsPresentationMode('picture-in-picture');
const inSmall = () => document.pictureInPictureElement === video || video.webkitPresentationMode === 'picture-in-picture';
const canShrink = () => (state.info.android ? appShrinks : !P.soft && (!!(document.pictureInPictureEnabled && video.requestPictureInPicture) || appleWindow()));

async function shrink() {
  if (state.info.android) { location.href = 'godl-small:'; return; }
  try {
    if (document.pictureInPictureElement) await document.exitPictureInPicture();
    else if (document.pictureInPictureEnabled && video.requestPictureInPicture) await video.requestPictureInPicture();
    else video.webkitSetPresentationMode(inSmall() ? 'inline' : 'picture-in-picture');
  } catch { toast('It can’t be put in a small window right now', true); }
}
$('p-small').addEventListener('click', shrink);

function smallChanged() {
  const on = inSmall();
  $('p-small').setAttribute('aria-pressed', String(on));
  $('player').classList.toggle('elsewhere', on);
  // Apple's window shows subtitles if they're the browser's to draw.
  if (P.cues && video.webkitPresentationMode) subTrack.mode = on ? 'showing' : 'hidden';
}
for (const e of ['enterpictureinpicture', 'leavepictureinpicture', 'webkitpresentationmodechanged']) video.addEventListener(e, smallChanged);

// The app is in a small window now, or no longer.
window.godlSmall = (on) => {
  $('player').classList.toggle('small', on);
  if (!on) stir();
};
window.godlShrinks = (can) => { appShrinks = can; showPlay(); };

// ---------- how it stands ----------

const nextTo = (n) => { if (P.info && P.info.live) return { step: n }; if (songs()) return songAt(n); const f = thisFile(); return f && P.files[P.files.indexOf(f) + n]; };

// What a message, a small window, a headset or a keyboard's media keys ask for.
window.godlPlay = (what, at) => {
  if (!P.id) return;
  const file = what === 'next' ? nextTo(1) : what === 'previous' ? nextTo(-1) : null;
  if (what === 'play' && P.plays && video.paused) playPause();
  else if (what === 'pause' && !video.paused) halt();
  else if (what === 'back') skip(-(at || 10));
  else if (what === 'forward') skip(at || 10);
  else if (what === 'to') seekTo(at);
  else if (file) { if (file.step) stepChannel(what === 'next' ? 'next' : 'prev'); else if (file.go) file.go(); else playFile(file.file); }
};

// An iPhone finds TVs by itself, and godl can't there: its button for them
// is for AirPlay, once there's one.
let airplay = false;
onStart.push(() => {
  if (!onIphone()) return;
  $('p-cast').hidden = true;
  $('p-cast').title = 'AirPlay';
  $('p-cast').setAttribute('aria-label', 'AirPlay');
  video.setAttribute('x-webkit-airplay', 'allow');
  video.addEventListener('webkitplaybacktargetavailabilitychanged', (e) => { airplay = e.availability === 'available'; showPlay(); });
});

let told = '', telling = 0;
function showPlay() {
  if (!state.info) return;   // The page is only just opening.
  showOrder();
  const film = !!(P.info && P.info.video);
  $('p-small').hidden = !film || !P.plays || !canShrink();
  if (onIphone()) $('p-cast').hidden = !airplay || !P.plays || !!P.soft;
  if (inApp()) {
    // It's told once for all that happens at a time.
    clearTimeout(telling);
    telling = setTimeout(tellPhone, 50);
  }
  if (tab && !state.info.android) tellBrowser(film);
}

function tellPhone() {
  const on = !!P.id && P.plays && !$('player').hidden;
  // With "own", the sound and the picture are the page's, and what the web
  // view does for a video of its own is left to the app.
  const stands = on ? {
    title: $('p-title').textContent, film: !!P.info.video, paused: video.paused, at: Math.round(now() * 1000), length: Math.round(duration() * 1000),
    own: !!P.soft, wide: video.videoWidth, high: video.videoHeight, speed: video.playbackRate, next: !!nextTo(1), previous: !!nextTo(-1),
  } : {};
  const say = encodeURIComponent(JSON.stringify(stands));
  if (say === told) return;
  told = say;
  location.href = 'godl-playing:' + say;
}

function tellBrowser(film) {
  if (!P.id || !P.plays) { tab.metadata = null; tab.playbackState = 'none'; return; }
  const title = $('p-title').textContent;
  if (!tab.metadata || tab.metadata.title !== title) tab.metadata = new MediaMetadata({ title, artist: 'godl' });
  tab.playbackState = video.paused ? 'paused' : 'playing';
  const length = duration(), at = now();
  if (tab.setPositionState) tab.setPositionState(length > 0 && at <= length ? { duration: length, position: at, playbackRate: video.playbackRate || 1 } : undefined);
  const does = {
    play: () => godlPlay('play'), pause: () => godlPlay('pause'), stop: () => godlPlay('pause'),
    seekbackward: (d) => godlPlay('back', d.seekOffset), seekforward: (d) => godlPlay('forward', d.seekOffset),
    seekto: length ? (d) => godlPlay('to', d.seekTime) : null,
    previoustrack: nextTo(-1) ? () => godlPlay('previous') : null, nexttrack: nextTo(1) ? () => godlPlay('next') : null,
    // When another tab is gone to, where the browser does that.
    enterpictureinpicture: film && canShrink() ? shrink : null,
  };
  for (const [k, f] of Object.entries(does)) {
    try { tab.setActionHandler(k, f); } catch { /* this browser doesn't know that one */ }
  }
}
for (const e of ['play', 'playing', 'pause', 'seeked', 'loadedmetadata', 'durationchange', 'resize', 'emptied', 'error', 'ended', 'ratechange']) video.addEventListener(e, showPlay);

// ---------- keeping up ----------
//
// Some films are more than a phone can decode in time, which shows in the
// pictures it leaves out. It goes on, but there may be a better way.

let frames = [0, 0], lagging = 0;
video.addEventListener('emptied', () => { frames = [0, 0]; lagging = 0; });
setInterval(() => {
  if (!P.id || !inApp() || P.soft || video.paused || document.hidden || !video.videoWidth || !video.getVideoPlaybackQuality) return;
  const q = video.getVideoPlaybackQuality(), all = q.totalVideoFrames - frames[0], lost = q.droppedVideoFrames - frames[1];
  frames = [q.totalVideoFrames, q.droppedVideoFrames];
  if (lagging < 0 || all < 10) return;
  lagging = lost > all / 2 ? lagging + 1 : 0;
  if (lagging < 6) return;
  lagging = -1;   // Once is enough.
  toast('This ' + thisThing() + ' can hardly keep up with this video. Another app, such as VLC, may do better.', true);
}, 1000);

// ---------- out of sight ----------
//
// Phones pause a film when its page goes out of sight. It was started to be
// heard, so it goes on, unless it was here that it was paused, or what
// paused it has nothing to do with that: a call, say.

let outOfSight = -1e9, stoppedAt = -1e9;
const SOON = 1500;
const goOn = () => { if (P.plays && !video.ended && video.paused) video.play().catch(() => {}); };
video.addEventListener('pause', () => {
  const t = performance.now();
  if (t - halted < 500 || video.ended) return;
  stoppedAt = t;
  if (document.hidden && t - outOfSight < SOON) goOn();
});
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) { showPlay(); return; }
  outOfSight = performance.now();
  if (outOfSight - stoppedAt < 500) goOn();
});
