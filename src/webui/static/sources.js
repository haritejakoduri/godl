'use strict';

// Where new things come from: photo posts, songs and parts of videos in the
// form for a new download, feeds, and what Google Takeout exports. See
// src/daemon/sources.rs for what's behind it.

// Nothing in here is for the other scripts, which have names of their own.
{

// ---------- a song, the whole video, only a part, or pictures ----------

// What's chosen belongs to the link it was chosen for.
const S = { link: '', how: 'whole', before: 'best', song: null, songOf: null, part: null, of: null, photos: null, had: '', hadSeq: 0, feedSeq: 0 };
const HOW = { song: ['note', 'Song'], whole: ['film', 'Whole video'], part: ['clock', 'Only a part'], photos: ['picture', 'Pictures'] };
// The same of a playlist or an album.
const HOW_LIST = { song: ['note', 'Songs'], whole: ['film', 'Videos'] };
const isMusic = (link) => hostOf(link).toLowerCase() === 'music.youtube.com';

const howBox = el('div', { class: 'well seg', id: 'src-how', role: 'radiogroup', 'aria-label': 'How much of it', hidden: true });
const songBox = el('div', { class: 'well', id: 'src-song', hidden: true });
const partBox = el('div', { class: 'well', id: 'src-part', hidden: true });
const photoBox = el('div', { class: 'well', id: 'src-photos', hidden: true });
const hadNote = el('p', { class: 'hint', id: 'src-had', role: 'status', hidden: true });
$('new-hint').after(howBox, songBox, partBox, photoBox);
$('new-msg').before(hadNote);

// Sites whose posts have pictures, as gallery-dl knows them.
const PHOTO_SITES = ('instagram.com twitter.com x.com bsky.app reddit.com redd.it pinterest.com pin.it tumblr.com flickr.com '
  + 'imgur.com weibo.com xiaohongshu.com vk.com 9gag.com').split(' ');
const hasPhotos = (link) => { const h = hostOf(link).toLowerCase(); return PHOTO_SITES.some((s) => ('.' + h).endsWith('.' + s)); };

const oneVideo = () => { const of = look.of; return kind === 'social' && newLinks().length === 1 && of && of.sizes !== undefined && !(of.count > 1) && !of.live ? of : null; };

const aList = () => { const of = look.of; return kind === 'social' && newLinks().length === 1 && of && of.count > 1 && !of.live ? of : null; };

function ways() {
  const v = oneVideo(), has = [];
  if (aList()) has.push('song', 'whole');
  if (v) has.push('song', 'whole', 'part');
  if (S.photos && S.photos.pictures) has.push('photos');
  return has;
}

function setHow(how) {
  if (how === 'song' && chosen.preset !== 'audio') { S.before = chosen.preset; chosen.preset = 'audio'; }
  if (how !== 'song' && S.how === 'song' && chosen.preset === 'audio') chosen.preset = S.before;
  S.how = how;
  renderNew();
}

howBox.addEventListener('keydown', (e) => {
  const all = [...howBox.querySelectorAll('button')], way = { ArrowRight: 1, ArrowLeft: -1 }[e.key], i = all.indexOf(e.target);
  if (!way || i < 0) return;
  e.preventDefault();
  const to = all[(i + way + all.length) % all.length];
  to.click();
  to.focus();
});

function renderHow(has) {
  howBox.hidden = has.length < 2;
  const names = aList() ? HOW_LIST : HOW, key = has.map((h) => (names[h] || HOW[h])[1]).join();
  if (howBox.key !== key) {
    howBox.key = key;
    howBox.replaceChildren(el('i', { class: 'drop' }), ...has.map((h) => el('button', { type: 'button', role: 'radio', 'data-how': h, onclick: () => setHow(h) }, icon((names[h] || HOW[h])[0]), (names[h] || HOW[h])[1])));
    howBox.firstChild.style.width = 'calc((100% - 8px) / ' + has.length + ')';
  }
  howBox.firstChild.style.transform = 'translateX(' + Math.max(0, has.indexOf(S.how)) * 100 + '%)';
  howBox.querySelectorAll('button').forEach((b) => {
    const on = b.dataset.how === S.how;
    b.setAttribute('aria-checked', String(on));
    b.tabIndex = on ? 0 : -1;
  });
}

// What a music app will show, to be put right first.
function renderSong(of) {
  if (S.songOf === of) return;
  S.songOf = of;
  S.song = Object.assign({ title: '', artist: '', album: '', date: '' }, of.song);
  const row = (name, label, hint) => {
    const input = el('input', { type: 'text', placeholder: hint, spellcheck: 'false', maxlength: 300 });
    input.value = S.song[name];
    input.addEventListener('input', () => { S.song[name] = input.value; });
    return el('label', { class: 'field' }, el('span', { class: 'lab', text: label }), input);
  };
  songBox.replaceChildren(el('div', { class: 'src-song' }, el('span', { class: 'src-cover', 'aria-hidden': 'true' }, of.picture ? el('img', { src: of.picture, alt: '' }) : icon('note')),
    el('div', {}, row('title', 'Title', of.name || 'Its name'), row('artist', 'Artist', 'Not known'))),
  row('album', 'Album', 'None'), row('date', 'Year', 'Not known'),
  el('p', { class: 'hint', text: 'Cover, title, artist and album are saved inside the song, so any music app shows them.' }));
}

// Of a list, each has its own.
function renderSongs(of) {
  if (S.songOf === of) return;
  S.songOf = of;
  S.song = null;
  songBox.replaceChildren(el('p', { class: 'hint', text: 'Each comes in the best sound there is, with its cover, title, artist and album saved inside.' }));
}

// "2:10", "1:02:03" or "75", in seconds.
function timeOf(s) {
  const m = /^\s*(?:(?:(\d+):)?(\d+):)?(\d+(?:\.\d+)?)\s*$/.exec(s);
  return m ? (+m[1] || 0) * 3600 + (+m[2] || 0) * 60 + +m[3] : NaN;
}

function renderPart(of) {
  // Not every site says how long it is. Then its times are only typed.
  const known = Math.floor(of.duration), all = known > 1 ? known : 24 * 3600;
  if (partBox.of !== of) {
    partBox.of = of;
    S.part = [0, known > 1 ? known : 60];
    const end = (n, label) => {
      const range = el('input', { type: 'range', min: 0, max: all, step: 1, 'aria-label': label });
      const text = el('input', { type: 'text', 'aria-label': label + ', as a time such as 2:10', autocapitalize: 'off', spellcheck: 'false' });
      const set = (v) => {
        // At least a second of it.
        S.part[n] = n ? Math.min(all, Math.max(v, S.part[0] + 1)) : Math.max(0, Math.min(v, S.part[1] - 1));
        renderNew();
      };
      range.addEventListener('input', () => set(+range.value));
      text.addEventListener('change', () => { const v = timeOf(text.value); if (v >= 0) set(v); else renderNew(); });
      text.addEventListener('focus', () => text.select());
      text.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); text.blur(); } });
      return { range, text, fill: el('i'), node: null, label };
    };
    partBox.ends = [end(0, 'Start'), end(1, 'End')];
    partBox.bar = el('i');
    partBox.replaceChildren(el('div', { class: 'src-bar', 'aria-hidden': 'true', hidden: !(known > 1) }, partBox.bar), ...partBox.ends.map((e) => el('div', { class: 'line slide' },
      el('div', { class: 'src-time' }, el('b', { text: e.label }), e.text), el('div', { class: 'tube', hidden: !(known > 1) }, e.fill, e.range))),
    el('p', { class: 'hint', text: 'It may begin a moment earlier, where the picture can be cut.' }));
  }
  partBox.ends.forEach((e, n) => {
    e.range.value = S.part[n];
    e.range.setAttribute('aria-valuetext', clock(S.part[n]));
    e.fill.style.width = 'calc(34px + (100% - 34px) * ' + S.part[n] / all + ')';
    if (document.activeElement !== e.text || timeOf(e.text.value) !== S.part[n]) e.text.value = clock(S.part[n]);
  });
  partBox.bar.style.left = S.part[0] / all * 100 + '%';
  partBox.bar.style.width = (S.part[1] - S.part[0]) / all * 100 + '%';
}

const partIs = () => S.how === 'part' && S.part && oneVideo() && (S.part[0] > 0 || !(S.part[1] >= oneVideo().duration - 1) || !(oneVideo().duration > 1)) ? S.part : null;

// ---------- the pictures of a post ----------

async function lookForPhotos(link) {
  const p = S.photos = { link, waiting: true };
  try {
    const r = await api('POST', 'api/photos', Object.assign({ type: 'social', links: [link], cookies_from_browser: field('new-browser') }, headerFields()));
    if (r.pictures.length) Object.assign(p, r, { on: new Set(r.pictures.map((_, i) => i + 1)) });
  } catch (e) { p.error = e.message; }
  p.waiting = false;
  if (S.photos !== p) return;
  // Without a video there's nothing else to have.
  if (p.pictures && !oneVideo()) S.how = 'photos';
  renderNew();
}

function renderPhotos(p) {
  if (photoBox.of !== p) {
    photoBox.of = p;
    const all = (v) => () => { p.on = new Set(v ? p.pictures.map((_, i) => i + 1) : []); renderNew(); };
    photoBox.sum = el('strong');
    photoBox.replaceChildren(el('div', { class: 'f-head' }, photoBox.sum, button('All', '', all(true), 'quiet'), button('None', '', all(false), 'quiet')),
      el('div', { class: 'src-grid' }, ...p.pictures.map(([w, h], i) => {
        const box = el('input', { type: 'checkbox', 'aria-label': 'Picture ' + (i + 1) + (w && h ? ', ' + w + ' × ' + h : '') });
        box.addEventListener('change', () => { if (box.checked) p.on.add(i + 1); else p.on.delete(i + 1); renderNew(); });
        return el('label', {}, box, icon('picture'), el('img', { src: 'api/photos/' + encodeURIComponent(p.key) + '/' + i, alt: '', loading: 'lazy', onerror: (e) => e.target.remove() }), tick());
      })),
      el('div', { class: 'line' }, el('b', { text: 'Full size' }), el('em', { text: 'As they were posted' })));
  }
  photoBox.querySelectorAll('input').forEach((b, i) => { b.checked = p.on.has(i + 1); });
  photoBox.sum.textContent = p.on.size + ' of ' + count(p.pictures.length, 'picture');
}

// ---------- all of that in the form ----------

function renderSources() {
  const links = newLinks(), link = links.length === 1 ? links[0] : '';
  if (S.link !== link) {
    if (S.how === 'song' && chosen.preset === 'audio') chosen.preset = S.before;
    Object.assign(S, { link, how: 'whole', photos: null, part: null, songOf: null, song: null });
    partBox.of = null;
    // What's there is music, so its sound is what's wanted.
    if (link && kind === 'social' && !onIphone() && isMusic(link) && chosen.preset !== 'audio') {
      S.before = chosen.preset;
      chosen.preset = 'audio';
      renderNew();
      return;
    }
  }
  const one = !!link && kind === 'social' && !onIphone();
  if (one && hasPhotos(link) && !S.photos && !look.waiting && look.key) lookForPhotos(link);
  if (!one) S.photos = null;

  // Sound only among the qualities is the same as a song.
  if (S.how === 'whole' && chosen.preset === 'audio') S.how = 'song';
  if (S.how === 'song' && chosen.preset !== 'audio') S.how = 'whole';
  const has = ways(), v = oneVideo(), list = aList();
  if (S.how !== 'whole' && S.how !== 'song' && !has.includes(S.how)) S.how = 'whole';
  renderHow(has);
  songBox.hidden = !(list ? S.how === 'song' : v && v.song && (S.how === 'song' || (S.how === 'part' && chosen.preset === 'audio')));
  if (!songBox.hidden) (list ? renderSongs : renderSong)(list || v);
  partBox.hidden = S.how !== 'part';
  if (!partBox.hidden) renderPart(v);
  const p = S.photos, photos = S.how === 'photos';
  photoBox.hidden = !photos;
  if (one && p && (p.waiting || p.pictures) && !v && !look.waiting) {
    $('look-name').textContent = p.pictures ? p.name || 'A post' : 'Looking for pictures…';
    $('look-about').textContent = joined([p.pictures && count(p.pictures.length, 'picture'), hostOf(link)]);
    $('look-pic').replaceChildren(tile('picture'));
  }
  const does = $('new-does'), plain = does.textContent.split(' · ')[0], add = (what) => { does.textContent = plain === 'Download' ? 'Download ' + what : plain + ' · ' + what; };
  if (photos) {
    renderPhotos(p);
    $('f-quality').hidden = $('new-watch').hidden = true;
    if (p.on.size) add(count(p.on.size, 'picture'));
    else does.textContent = 'Tick at least one';
    $('new-submit').disabled = !p.on.size;
  } else if (partIs()) add(clock(S.part[1] - S.part[0]));
  if (S.how === 'song' && !howBox.hidden) $('f-quality').hidden = true;
  renderFound(link);
  askHad(links);
}
onNew.push(renderSources);

onJob.push((body, links) => {
  if (links.length !== 1 || links[0] !== S.link) return;
  if (S.how === 'photos' && S.photos && S.photos.on) Object.assign(body, { pictures: true, chosen: S.photos.on.size < S.photos.pictures.length ? [...S.photos.on].sort((a, b) => a - b) : [], title: S.photos.name, format: '' });
  else {
    const part = partIs();
    if (part) body.part = part;
    if (!songBox.hidden && S.song) body.song = S.song;
  }
});

// Says which of them there were before. They can be had again all the same.
async function askHad(links) {
  const some = links.filter((l) => /^https?:/i.test(l) && (kindChosen ? kind : kindOf(l)) === 'social');
  const body = { links: some, preset: chosen.preset, pictures: S.how === 'photos', single: some.length > 0 && some.every(inList) && !chosen.whole };
  const key = some.length && kind === 'social' && !partIs() ? JSON.stringify(body) : '';
  if (S.had === key) return;
  S.had = key;
  hadNote.hidden = true;
  const seq = ++S.hadSeq;
  if (!key) return;
  const all = await api('POST', 'api/had', body).catch(() => []);
  const had = all.filter(Boolean);
  if (seq !== S.hadSeq || !had.length) return;
  const day = new Date(Math.max(...had) * 1000).toLocaleDateString([], { day: 'numeric', month: 'long', year: 'numeric' });
  hadNote.textContent = some.length === 1 ? 'You’ve had this before, on ' + day + '.' : had.length + ' of these you’ve had before, the last on ' + day + '.';
  hadNote.hidden = false;
}

// ---------- feeds ----------

const mayFeed = (link) => kind === 'url' && /^https?:\/\//i.test(link) && !look.waiting && !!look.of && (look.of.page || /rss|atom|feed|podcast|\.xml/i.test(link));

// A feed at the link, or on the page there, can be followed.
async function renderFound(link) {
  const may = !!link && mayFeed(link);
  if (F.feed && F.feed.at !== link) F.feed = null;
  if (F.feed && F.feed.name && may && F.feed.own) {
    $('look-name').textContent = F.feed.name;
    $('look-about').textContent = joined([F.feed.torrents ? 'Torrents' : 'Podcast', F.feed.count > 1 && F.feed.count + (F.feed.torrents ? ' torrents' : ' episodes'), hostOf(link)]);
    if (F.feed.picture) $('look-pic').replaceChildren(el('img', { src: F.feed.picture, alt: '' }));
  }
  if (!may || F.feed) return;
  const now = F.feed = { at: link };
  try {
    const r = await api('POST', 'api/feed', { type: 'url', links: [link] });
    if (r && r.link) Object.assign(now, r);
  } catch { /* It's a link like any other. */ }
  if (F.feed === now && now.link) renderNew();
}

// ---------- the export of Google Takeout ----------

// Out of a zip of any size only what's needed is read, right here.
const CSV_MOST = 8 << 20, ALL_MOST = 48 << 20;
const partOf = async (file, from, size) => new DataView(await file.slice(from, from + size).arrayBuffer());
const long = (d, at) => d.getUint32(at, true) + d.getUint32(at + 4, true) * 4294967296;

async function listZip(file) {
  const near = Math.max(0, file.size - 65557), end = await partOf(file, near, 65557);
  let at = end.byteLength - 22;
  while (at >= 0 && end.getUint32(at, true) !== 0x06054b50) at--;
  if (at < 0) throw new Error(file.name + ' isn’t a whole .zip file.');
  let size = end.getUint32(at + 12, true), from = end.getUint32(at + 16, true);
  // Those over 4 GB say it elsewhere.
  if (at >= 20 && end.getUint32(at - 20, true) === 0x07064b50) {
    const more = await partOf(file, long(end, at - 12), 56);
    if (more.byteLength < 56 || more.getUint32(0, true) !== 0x06064b50) throw new Error(file.name + ' can’t be read.');
    [size, from] = [long(more, 40), long(more, 48)];
  }
  if (size > ALL_MOST) throw new Error(file.name + ' has too many files in it.');
  const d = await partOf(file, from, size), all = [], text = new TextDecoder();
  for (let i = 0; i + 46 <= d.byteLength && d.getUint32(i, true) === 0x02014b50;) {
    const n = d.getUint16(i + 28, true), extra = d.getUint16(i + 30, true), name = text.decode(new Uint8Array(d.buffer, i + 46, Math.min(n, d.byteLength - i - 46)));
    const e = { name, how: d.getUint16(i + 10, true), secret: d.getUint16(i + 8, true) & 1, size: d.getUint32(i + 20, true), full: d.getUint32(i + 24, true), at: d.getUint32(i + 42, true) };
    // Sizes that don't fit are in here, in this order.
    for (let x = i + 46 + n; x + 4 <= Math.min(i + 46 + n + extra, d.byteLength); x += 4 + d.getUint16(x + 2, true)) {
      if (d.getUint16(x, true) !== 1) continue;
      const stop = Math.min(x + 4 + d.getUint16(x + 2, true), d.byteLength);
      let y = x + 4;
      for (const k of ['full', 'size', 'at']) if (e[k] === 0xffffffff && y + 8 <= stop) { e[k] = long(d, y); y += 8; }
    }
    if (/\.csv$/i.test(name) && !e.secret && (e.how === 0 || e.how === 8) && e.full <= CSV_MOST && e.size <= CSV_MOST) all.push(e);
    i += 46 + n + extra + d.getUint16(i + 32, true);
  }
  return all;
}

async function readExport(files) {
  const entries = [], data = [];
  let size = 0;
  const add = (name, packed, blob) => {
    if (entries.length >= 2000 || size + blob.size > ALL_MOST) return;
    size += blob.size;
    entries.push({ name, size: blob.size, packed });
    data.push(blob);
  };
  for (const file of files) {
    if (/\.csv$/i.test(file.name)) { if (file.size <= CSV_MOST) add(file.name, false, file); continue; }
    if (!/\.zip$/i.test(file.name) && !/zip/.test(file.type)) throw new Error('Choose the .zip from Google Takeout, or the .csv files in it.');
    for (const e of await listZip(file)) {
      const head = await partOf(file, e.at, 30);
      if (head.byteLength < 30 || head.getUint32(0, true) !== 0x04034b50) continue;
      const from = e.at + 30 + head.getUint16(26, true) + head.getUint16(28, true);
      add(e.name, e.how === 8, file.slice(from, from + e.size));
    }
  }
  return api('POST', 'api/takeout', new Blob([JSON.stringify(entries) + '\n', ...data]), true);
}

const T = { step: 'file', found: null, tab: 'channels', on: { channels: new Set(), playlists: new Set() }, find: '', preset: '1080p', folders: true, output: '', busy: [], few: true, msg: '' };
const takeout = el('div', { id: 'watch-takeout', hidden: true });
$('watch-follow').after(takeout);
const idOf = (tab, i) => T.found[tab][i].id;
const isHere = (id) => F.all.some((f) => !f.rss && (f.link + '/').includes('/' + id + '/')) || F.all.some((f) => f.link.includes('list=' + id));

async function chooseExport(files) {
  if (!files.length) return;
  T.msg = 'Reading it…';
  drawTakeout();
  try {
    const found = await readExport([...files]);
    Object.assign(T, { found, step: 'pick', msg: '', find: '', tab: found.channels.length ? 'channels' : 'playlists', on: { channels: new Set(), playlists: new Set() } });
  } catch (e) { T.msg = e.message || 'That file can’t be read.'; T.wrong = true; }
  drawTakeout();
  T.wrong = false;
}

const pickedOf = (tab) => T.found[tab].filter((_, i) => T.on[tab].has(i));
const whatPicked = () => [['channels', 'channel'], ['playlists', 'playlist']].map(([tab, one]) => T.on[tab].size && count(T.on[tab].size, one)).filter(Boolean).join(' and ');

function drawTakeout() {
  const old = takeout.step;
  takeout.step = T.step;
  takeout.replaceChildren(...{ file: drawFile, pick: drawPick, before: drawBefore, done: drawDone }[T.step]());
  if (old !== T.step) { window.scrollTo(0, 0); const h = takeout.querySelector('h2'); if (h && old) { h.tabIndex = -1; h.focus({ preventScroll: true }); } }
}

function drawFile() {
  const input = el('input', { type: 'file', accept: '.zip,.csv,application/zip,text/csv', multiple: true });
  input.addEventListener('change', () => chooseExport(input.files));
  return [el('section', { class: 'gl card src-file' }, el('h2', { text: 'Bring your channels from YouTube' }),
    el('ol', {}, el('li', {}, 'At ', el('a', { href: 'https://takeout.google.com/', target: '_blank', rel: 'noopener noreferrer', text: 'takeout.google.com' }), ' choose only “YouTube”, with subscriptions and playlists.'),
      el('li', { text: 'Google sends you a .zip file.' }), el('li', { text: 'Open it here. You choose what godl follows.' })),
    el('label', { class: 'cta filebtn' }, icon('upload'), 'Choose the file', input),
    el('p', { class: T.wrong ? 'msg err' : 'msg', role: 'status', text: T.msg }),
    el('p', { class: 'hint src-only', text: 'It’s only read on ' + (inApp() ? 'this phone' : 'this device and by your godl') + ', whatever its size.' }))];
}

function drawPick() {
  const list = el('ul', { class: 'gl rows src-list' }), all = el('button', { type: 'button', class: 'chip' }), go2 = button('', '', () => toBefore(), 'cta'), none = el('p', { class: 'foot-note' });
  const search = el('input', { type: 'search', placeholder: 'Search', 'aria-label': 'Search in it' });
  search.value = T.find;
  let shown = [];
  const more = growing('li', () => fill());
  const sum = () => {
    const what = whatPicked(), open = shown.filter((i) => !hereAlready(i));
    go2.textContent = what ? 'Continue with ' + what : 'Tick at least one';
    go2.disabled = !what;
    const every = open.length > 0 && open.every((i) => T.on[T.tab].has(i));
    all.textContent = every ? 'Tick none' : 'Tick all shown';
    all.hidden = !open.length;
    all.onclick = () => { open.forEach((i) => (every ? T.on[T.tab].delete(i) : T.on[T.tab].add(i))); fill(); };
  };
  const hereAlready = (i) => T.tab === 'channels' && isHere(idOf('channels', i));
  const fill = () => {
    const words = T.find.trim().toLowerCase();
    shown = T.found[T.tab].map((_, i) => i).filter((i) => T.found[T.tab][i].name.toLowerCase().includes(words));
    const rows = shown.slice(0, more.n).map((i) => {
      const it = T.found[T.tab][i], had = hereAlready(i), box = el('input', { type: 'checkbox', disabled: had });
      box.checked = T.on[T.tab].has(i);
      box.addEventListener('change', () => { if (box.checked) T.on[T.tab].add(i); else T.on[T.tab].delete(i); sum(); });
      return el('li', {}, el('label', { class: had ? 'row off' : 'row' }, box, had ? el('span', { class: 'tick', 'aria-hidden': 'true' }) : tick(), el('span', { class: 'x' }, el('b', { text: it.name }),
        had ? el('span', { text: 'You follow it already' }) : it.videos ? el('span', { text: count(it.videos.length, 'video') }) : null)));
    });
    list.replaceChildren(...rows, more.end);
    more.of(shown.length);
    list.hidden = !shown.length;
    none.textContent = shown.length ? '' : T.find ? 'Nothing here is called that.' : 'There are none in it.';
    sum();
  };
  search.addEventListener('input', () => { T.find = search.value; more.reset(); fill(); });
  const tabs = el('div', { class: 'chips', 'aria-label': 'What’s in it' });
  const tab = (t) => { T.tab = t; more.reset(); choices(tabs, [['channels', 'Channels · ' + T.found.channels.length], ['playlists', 'Playlists · ' + T.found.playlists.length]], T.tab, tab); fill(); };
  tab(T.tab);
  return [el('h2', { class: 'over', text: 'Tick what you want' }), tabs, el('label', { class: 'gl tv-find src-find' }, icon('search'), search), el('div', { class: 'src-all' }, all), list, none, el('div', { class: 'src-go' }, go2)];
}

async function toBefore() {
  Object.assign(T, { step: 'before', busy: [], msg: '' });
  drawTakeout();
  // Only of few, and by their small feeds: it's just a hint.
  const ids = pickedOf('channels').map((c) => c.id);
  if (!ids.length || ids.length > 20) return;
  const busy = await api('POST', 'api/takeout/busy', ids).catch(() => []);
  if (T.step === 'before' && busy.length) { T.busy = busy; drawTakeout(); }
}

function drawBefore() {
  const channels = pickedOf('channels'), lists = pickedOf('playlists');
  const lineOf = (name, small, says, click) => el('button', { type: 'button', class: 'line', onclick: click }, el('b', {}, name, small ? el('small', { text: small }) : null), el('em', { text: says }), icon('next'));
  const flip = (name, small, key) => { const box = el('input', { type: 'checkbox' }); box.checked = T[key]; box.addEventListener('change', () => { T[key] = box.checked; }); return el('label', { class: 'line' }, el('b', {}, name, el('small', { text: small })), box, el('i', { class: 'sw' })); };
  const names = channels.filter((c) => T.busy.includes(c.id)).map((c) => c.name);
  const start = button(channels.length ? 'Start following' : 'Start downloading', '', () => startImport(start), 'cta');
  return [el('h2', { class: 'over', text: 'Before you start' }), el('section', { class: 'gl card' },
    lineOf('Quality', 'For all of them', QUALITY[T.preset] || T.preset, (e) => openMenu(e.currentTarget, state.info.presets.map((p) => ({ text: QUALITY[p.name] || p.name, on: p.name === T.preset, do: () => { T.preset = p.name; drawTakeout(); } })))),
    lineOf('Save to', '', folderName(T.output), async () => { const dir = await pickFolder('Save to', T.output, state.info.downloads); if (dir !== undefined) { T.output = dir; drawTakeout(); } }),
    flip('A folder for each', 'With its name', 'folders'),
    names.length ? flip('Keep only the newest 10', names.slice(0, 3).join(', ') + (names.length > 3 ? ' and ' + (names.length - 3) + ' more post' : names.length > 1 ? ' post' : ' posts') + ' a lot.', 'few') : null),
  el('p', { class: 'foot-note', text: joined([channels.length && 'Of channels only new videos download, not the old ones', lists.length && 'Of playlists all videos do, one after another with breaks']).replace(' · ', '. ') + '.' }),
  el('p', { class: 'msg', role: 'status' }), el('div', { class: 'src-go' }, start)];
}

async function startImport(by) {
  by.disabled = true;
  const msg = takeout.querySelector('.msg');
  say(msg, 'Starting…');
  const all = pickedOf('channels'), playlists = pickedOf('playlists');
  try {
    T.followed = await api('POST', 'api/takeout/start', { preset: T.preset, output: T.output, folders: T.folders, all, playlists, few: T.few ? T.busy : [] });
    T.lists = playlists.length;
    T.step = 'done';
    T.found = null;
    loadFollows();
    drawTakeout();
  } catch (e) { say(msg, e.message, 'err'); by.disabled = false; }
}

function drawDone() {
  const line = (name, text) => el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'film', 'aria-hidden': 'true' }, icon('check')), el('div', { class: 'x' }, el('b', { text: name }), el('span', { text })));
  const hours = state.info.settings.follow_hours, soon = hours === 1 ? 'the next hour' : 'the next ' + hours + ' hours';
  return [el('h2', { class: 'over', text: 'All set' }), el('ul', { class: 'gl rows' },
    T.followed || !T.lists ? line(count(T.followed, 'channel') + ' followed', 'godl looks at them one by one, spread over ' + soon) : null,
    T.lists ? line(count(T.lists, 'playlist') + ' downloading', 'One video after another, with breaks') : null),
  el('div', { class: 'src-go' }, button('Done', '', () => { T.step = 'file'; go('#watch/follow', true); }, 'cta'))];
}

addPage('watch', 'takeout', {
  title: () => 'From Google Takeout',
  up: '#watch/follow',
  tools: () => [],
  open: () => {
    if (onIphone()) { go('#watch', true); return; }
    if (T.step === 'done') T.step = 'file';
    T.msg = '';
    drawTakeout();
  },
});
}
