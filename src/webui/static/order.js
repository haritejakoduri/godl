'use strict';

// Songs one after another: in their order or shuffled, once or over and
// over. And how fast anything plays. What's in app.js, play.js and
// library.js is known here.

// ---------- what comes next ----------

const order = {
  item: '',                         // the album in the library it was begun from
  of: '', keys: [], at: 0,          // while shuffled: of what, all that were and will be played, and which it is
};
const shuffled = (all) => {
  const a = [...all];
  for (let i = a.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [a[i], a[j]] = [a[j], a[i]]; }
  return a;
};

// The songs this one is among: {of, now, all: [{key, go}]}, or nothing if
// it isn't a song.
function songs() {
  if (!P.req || P.req.kind !== 'job' || !P.info || P.info.video || P.info.live) return null;
  const f = P.req.file || P.info.file, { job } = P.req;
  const inItem = (i) => {
    const e = i && i.kind === 'music' && i.entries.length > 1 && i.entries.find((n) => n.job === job && n.file === f);
    return e ? { of: i.id, now: e.job + '/' + e.file, all: i.entries.map((n) => ({ key: n.job + '/' + n.file, go: () => playEntry(i, n) })) } : null;
  };
  const files = P.files.filter((n) => typeOf(n.file) === 'note'), is = thisFile();
  return inItem(itemOf(order.item))
    || (files.length > 1 && files.includes(is) ? { of: 'job ' + job, files: true, now: is.file, all: files.map((n) => ({ key: n.file, go: () => playFile(n.file) })) } : null)
    || L.items.reduce((found, i) => found || inItem(i), null)
    || { of: 'job ' + job, now: f || '', all: [{ key: f || '', go: () => {} }] };
}

// Brings the shuffled order up to date with what there is and what's on.
function shuffleOn(s) {
  const all = s.all.map((n) => n.key), { now } = s;
  if (order.of !== s.of || !order.keys.length) {
    Object.assign(order, { of: s.of, keys: [now, ...shuffled(all.filter((k) => k !== now))], at: 0 });
    return;
  }
  const left = (k) => all.includes(k);
  order.at -= order.keys.slice(0, order.at).filter((k) => !left(k)).length;
  order.keys = order.keys.filter(left);
  for (const k of all) if (!order.keys.includes(k)) order.keys.splice(order.at + 1 + Math.floor(Math.random() * (order.keys.length - order.at)), 0, k);
  if (order.keys[order.at] === now) return;
  // Chosen by hand: it's played now, and not once more later.
  const later = order.keys.indexOf(now, order.at + 1);
  if (later >= 0) order.keys.splice(later, 1);
  order.keys.splice(++order.at, 0, now);
}

// The song that many further on. `itself` is for when one has come to its
// end, and not for someone who wants the next.
function songAt(n, itself) {
  const s = songs();
  if (!s) return null;
  const go = (key, at) => ({ go: () => { if (at !== undefined) order.at = at; if (key === s.now) fromStart(); else s.all.find((i) => i.key === key).go(); } });
  if (itself && prefs.repeat === 'one') return { go: fromStart };
  if (!prefs.shuffle) {
    const i = s.all.findIndex((k) => k.key === s.now) + n, to = s.all[i] || (prefs.repeat ? s.all[(i + s.all.length) % s.all.length] : null);
    return to && go(to.key);
  }
  shuffleOn(s);
  const at = order.at + n, end = order.keys.length;
  if (at >= end && prefs.repeat) {
    // Another round, which doesn't begin with the one that's just been on.
    const more = shuffled(s.all.map((k) => k.key));
    if (more[0] === order.keys[end - 1]) more.push(more.shift());
    // What was played long ago needn't be kept.
    const old = Math.max(0, order.at - s.all.length);
    order.keys = [...order.keys.slice(old), ...more];
    order.at -= old;
    return go(order.keys[order.at + n], order.at + n);
  }
  return at >= 0 && at < end ? go(order.keys[at], at) : null;
}
function fromStart() {
  seekTo(0);
  video.play().catch(() => {});
}
// One has come to its end. Answers whether that's been seen to.
function songOver() {
  const s = songs();
  if (!s) return false;
  const next = songAt(1, true);
  if (next) next.go();
  // A disc that was played by itself may go on with the next one.
  return !!next || !!prefs.shuffle || !s.files;
}
onClosed.push(() => Object.assign(order, { item: '', of: '', keys: [], at: 0 }));

// ---------- its buttons ----------

const REPEATS = { '': ['Repeat', 'repeat'], all: ['Repeat all of them', 'repeat'], one: ['Repeat this one', 'repeat-one'] };
const oShuffle = round('Shuffle', 'shuffle', () => { prefs.shuffle = !prefs.shuffle; order.of = ''; savePrefs(); showPlay(); });
const oBefore = round('Previous song', 'before', () => { const s = songAt(-1); if (s) s.go(); });
const oAfter = round('Next song', 'after', () => { const s = songAt(1); if (s) s.go(); });
const oRepeat = round('Repeat', 'repeat', () => {
  const many = (songs() || { all: [] }).all.length > 1;
  prefs.repeat = { '': many ? 'all' : 'one', all: 'one', one: '' }[prefs.repeat || ''];
  savePrefs();
  showPlay();
});
const oAll = el('div', { class: 'p-order', hidden: true }, oShuffle, oBefore, oAfter, oRepeat);
$('p-dur').after(oAll);

function showOrder() {
  const s = songs();
  oAll.hidden = !s;
  if (!s) return;
  const many = s.all.length > 1, [says, pic] = REPEATS[prefs.repeat || ''];
  oShuffle.hidden = oBefore.hidden = oAfter.hidden = !many;
  oShuffle.setAttribute('aria-pressed', String(!!prefs.shuffle));
  oBefore.disabled = !songAt(-1);
  oAfter.disabled = !songAt(1);
  oRepeat.setAttribute('aria-pressed', String(!!prefs.repeat));
  if (oRepeat.title === says && oRepeat.firstChild.pic === pic) return;
  oRepeat.title = says;
  oRepeat.setAttribute('aria-label', says);
  oRepeat.firstChild.pic = pic;
  setIcon(oRepeat.firstChild, pic);
}

// ---------- how fast ----------
//
// Films keep the speed chosen for one until the page is closed. Sound
// begins at the usual one each time the player is opened, or a song would
// run like the lecture before it. Live TV has only one.

const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 2.5, 3, 3.5, 4];
const speeds = { film: 1, sound: 1 };
const speedKind = () => (P.info && P.info.video ? 'film' : 'sound');
const speedNow = () => (!P.info || P.info.live ? 1 : speeds[speedKind()]);
const speedText = (v) => v + '×';

// A new address sets the element back to its default.
function wearSpeed() {
  const v = speedNow();
  video.preservesPitch = video.webkitPreservesPitch = video.mozPreservesPitch = true;
  if (video.defaultPlaybackRate !== v) video.defaultPlaybackRate = v;
  if (video.playbackRate !== v) video.playbackRate = v;
  $('p-speed').value = String(v);
  $('p-speed-wrap').classList.toggle('other', v !== 1);
  $('p-speed-now').textContent = speedText(v);
}
function setSpeed(v) {
  if (!P.info || P.info.live) return;
  speeds[speedKind()] = v;
  wearSpeed();
}
$('p-speed').replaceChildren(...[...SPEEDS].reverse().map((v) => el('option', { value: String(v), text: v === 1 ? 'Usual speed' : speedText(v) })));
$('p-speed').addEventListener('change', (e) => setSpeed(+e.target.value));
for (const e of ['loadstart', 'loadedmetadata', 'play']) video.addEventListener(e, wearSpeed);
onClosed.push(() => { speeds.sound = 1; });

document.addEventListener('keydown', (e) => {
  if ($('player').hidden || e.ctrlKey || e.metaKey || e.altKey || inField(e.target) || asking() || !$('p-fallback').hidden) return;
  const by = { '<': -1, '>': 1 }[e.key];
  if (!by) return;
  e.preventDefault();
  const to = SPEEDS[SPEEDS.indexOf(speedNow()) + by];
  if (to) setSpeed(to);
});
