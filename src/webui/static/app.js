// godl's web interface. Plain script, no framework and no build step:
// everything it does goes through the daemon's /api routes, and live
// updates arrive over one Server-Sent Events feed.
'use strict';

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'class') e.className = v;
    else if (k === 'text') e.textContent = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) e.setAttribute(k, v === true ? '' : v);
  }
  for (const kid of kids) if (kid != null) e.append(kid);
  return e;
};

// A pictogram from the sheet at the top of the page.
function icon(name, cls) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('class', cls ? 'i ' + cls : 'i');
  svg.setAttribute('aria-hidden', 'true');
  setIcon(svg, name);
  return svg;
}
// Its shape is copied. Drawn by way of <use>, it loses its colour in some
// phones' web views, and a long list takes longer.
function setIcon(svg, name) {
  const from = $('i-' + name);
  svg.setAttribute('viewBox', from.getAttribute('viewBox'));
  svg.replaceChildren(from.firstElementChild.cloneNode());
}
const button = (label, name, onclick, cls = '') => el('button', { type: 'button', class: 'btn ' + cls, onclick }, name ? icon(name) : null, label);

// Fills a bar this far, from 0 to 1, or shows it as busy where `part` is
// null. The fill is a new one when that changes, or it would slide over
// from where the other left it.
function setBar(bar, part) {
  const busy = part === null;
  if (!bar.firstChild || bar.classList.contains('busy') !== busy) {
    bar.classList.toggle('busy', busy);
    bar.replaceChildren(el('i'));
  }
  bar.firstChild.style.transform = busy ? '' : 'scaleX(' + part + ')';
}

// Phones that no longer get updates have a web view from 2020.
if (!Element.prototype.replaceChildren) {
  Element.prototype.replaceChildren = DocumentFragment.prototype.replaceChildren = function (...nodes) {
    this.textContent = '';
    this.append(...nodes);
  };
}
document.querySelectorAll('.i > use').forEach((u) => setIcon(u.parentNode, u.getAttribute('href').slice(3)));

// Lists can hold thousands, which would take a phone seconds to draw. They
// grow by this many whenever their end comes near, which `end`, put after
// the last one, is there to notice.
const STEP = 100;
function growing(tag, draw) {
  const g = {
    n: STEP,
    end: el(tag, { class: 'goes-on', 'aria-hidden': 'true', hidden: true }),
    // Whether there's more to come, of `all`.
    of(all) { g.end.hidden = all <= g.n; },
    // From the start again, or as far as what was `y` down the page.
    reset(y = 0) { g.n = STEP + Math.ceil(y / 40); },
  };
  const seen = new IntersectionObserver((e) => {
    // Several at once when one scrolls fast; the last says how it is now.
    if (!e[e.length - 1].isIntersecting) return;
    g.n += STEP;
    draw();
    // Still in view, it wouldn't be heard of again.
    seen.unobserve(g.end);
    seen.observe(g.end);
  });
  seen.observe(g.end);
  return g;
}

// ---------- text ----------

function sized(n) {
  if (!(n > 0)) return ['0', 'B'];
  const u = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return [i === 0 ? String(n) : n.toFixed(n < 10 ? 1 : 0), u[i]];
}
const bytes = (n) => sized(n).join('\u00a0');   // never apart at the end of a line
const rate = (n) => bytes(n) + '/s';
const count = (n, one, many) => n + ' ' + (n === 1 ? one : many || one + 's');
const joined = (parts) => parts.filter(Boolean).join(' · ');

// Nobody needs to know to the second when it's hours away.
function span(s) {
  if (s < 60) return Math.max(1, Math.round(s)) + ' s';
  const m = Math.round(s / 60);
  if (m < 60) return m + ' min';
  const h = Math.floor(m / 60);
  if (h < 24) return h + ' h' + (m % 60 ? ' ' + (m % 60) + ' min' : '');
  return count(Math.round(h / 24), 'day');
}
function clock(s) {
  if (!(s >= 0) || !isFinite(s)) return '0:00';
  s = Math.floor(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  const mm = h ? String(m).padStart(2, '0') : String(m);
  return (h ? h + ':' : '') + mm + ':' + String(sec).padStart(2, '0');
}
const percent = (done, total) => Math.floor((done / total) * 100) + '%';

// Whether keys pressed there are for what's written or set in it.
const inField = (node) => /^(INPUT|TEXTAREA|SELECT)$/.test(node.tagName) && !/^(checkbox|radio)$/.test(node.type);

const base = (p) => (p || '').replace(/[\\/]+$/, '').split(/[\\/]/).pop();
const lines = (text) => text.split('\n').map((s) => s.trim()).filter((s) => s && !s.startsWith('#'));
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const langName = (code) => {
  if (!code || code === 'und') return '';
  try { return new Intl.DisplayNames([navigator.language || 'en'], { type: 'language' }).of(code) || code; } catch { return code; }
};

const TYPES = Object.entries({
  film: 'mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob',
  note: 'mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape',
  picture: 'jpg jpeg png gif webp avif heic bmp tif tiff svg raw dng cr2 nef psd',
  archive: 'zip tar gz tgz bz2 xz txz zst 7z rar lz lz4 cab',
  disc: 'iso img dmg vhd vhdx vmdk qcow2 wim',
  app: 'exe msi deb rpm apk appimage flatpak snap pkg jar msix xapk',
  doc: 'pdf epub mobi azw3 txt md doc docx odt rtf xls xlsx ods csv ppt pptx odp html json xml srt vtt',
}).reduce((map, [type, exts]) => { exts.split(' ').forEach((x) => map.set(x, type)); return map; }, new Map());
const typeOf = (name) => { const m = /\.([a-z0-9]{1,8})$/i.exec(name); return (m && TYPES.get(m[1].toLowerCase())) || ''; };
const isMedia = (type) => type === 'film' || type === 'note';

// ---------- talking to godl ----------

async function api(method, path, body, raw) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    if (raw) { opts.body = body; } else { opts.body = JSON.stringify(body); opts.headers['Content-Type'] = 'application/json'; }
  }
  let resp;
  try {
    resp = await fetch(path, opts);
  } catch {
    throw new Error("Can’t reach godl. Is it still running?");
  }
  if (resp.status === 401) {
    banner('This page has to sign in again. Run "godl web" in a terminal to open it afresh.');
    throw new Error('Not signed in.');
  }
  const data = await resp.json().catch(() => ({}));
  if (!resp.ok) throw new Error(data.error || resp.statusText);
  return data;
}

// What's wrong with the page as a whole; stays until it's put right.
function banner(text) {
  $('banner').textContent = text;
  $('banner').hidden = !text;
}

// What became of something just done. Goes by itself.
function toast(text, bad) {
  const t = el('div', { class: bad ? 'toast err' : 'toast' }, icon(bad ? 'alert' : 'check'), el('span', { text }));
  t.addEventListener('click', () => t.remove());
  $('toasts').append(t);
  while ($('toasts').children.length > 3) $('toasts').firstChild.remove();
  setTimeout(() => t.remove(), bad ? 9000 : 4000);
}

function say(node, text, kind) {
  node.textContent = text || '';
  node.classList.toggle('err', kind === 'err');
  node.classList.toggle('ok', kind === 'ok');
}

// Asks before what can't be undone. Answers with the value of the button
// chosen, or with nothing.
function ask(title, text, choices) {
  const d = $('ask');
  $('ask-title').textContent = title;
  $('ask-text').textContent = text;
  return new Promise((done) => {
    const close = (v) => { done(v); if (d.close) d.close(); else d.removeAttribute('open'); };
    const buttons = choices.map(([label, value, cls]) => button(label, '', () => close(value), cls));
    $('ask-acts').replaceChildren(...buttons, button('Cancel', '', () => close()));
    d.onclose = () => done();
    d.onclick = (e) => { if (e.target === d) close(); };
    if (d.showModal) d.showModal(); else d.setAttribute('open', '');
  });
}

const state = {
  info: null,         // /api/state
  loaded: false,      // whether the feed has said anything yet
  jobs: new Map(),    // id -> job
  order: [],          // ids, oldest first
  shown: [],          // jobs on show, in their order there
  rows: new Map(),    // id -> what its row is made of
  selected: new Set(),
  selecting: false,
  left: false,        // whether godl stopped serving this page
};

// ---------- going back ----------
//
// Sections, opened downloads and folders are addresses, so Back works on
// them by itself. What only covers the page takes a step in its history
// too: on a phone, Back is how such things are closed.

const layers = [];
let leaving = false;
function openLayer(close) {
  layers.push(close);
  history.pushState({ layer: layers.length }, '');
}
function closeLayer() {
  if (!layers.length || leaving) return;
  leaving = true;
  history.back();
}
window.addEventListener('popstate', (e) => {
  leaving = false;
  const left = (e.state && e.state.layer) || 0;
  while (layers.length > left) layers.pop()();
});

// ---------- where the page is ----------

const VIEWS = { downloads: 'Downloads', new: 'Add download', remote: 'Servers', share: 'Share a folder', settings: 'Settings' };
// Wide enough to open a download beside the list, as in app.css.
const beside = window.matchMedia('(min-width: 1280px)');

let here = { view: '', at: [], hash: '' };
const trail = [];            // the addresses back to the first
const scrolls = new Map();   // how far down each was left
let replacing = false;
if ('scrollRestoration' in history) history.scrollRestoration = 'manual';

const address = (...parts) => '#' + parts.map(encodeURIComponent).join('/');
function route() {
  const [view, ...at] = location.hash.slice(1).split('/').filter(Boolean).map((s) => {
    try { return decodeURIComponent(s); } catch { return s; }
  });
  return Object.keys(VIEWS).includes(view) ? { view, at, hash: location.hash } : { view: 'downloads', at: [], hash: '#downloads' };
}
function go(hash, replace) {
  if (hash === here.hash) return;
  replacing = !!replace;
  if (replace) location.replace(hash); else location.hash = hash;
}
// Up from a folder or an opened download, by way of Back if that leads there.
function goUp() {
  const up = address(here.view, ...here.at.slice(0, -1));
  if (trail[trail.length - 2] === up) history.back(); else go(up, true);
}

function show() {
  const from = here;
  here = route();
  if ($('ask').open) $('ask').close();
  if (replacing) trail.pop();
  replacing = false;
  if (trail[trail.length - 2] === here.hash) trail.pop();
  else if (trail[trail.length - 1] !== here.hash) trail.push(here.hash);

  const { view, at } = here;
  document.body.dataset.view = view;
  for (const v of Object.keys(VIEWS)) $('view-' + v).hidden = v !== view;
  document.querySelectorAll('.nav a[data-view]').forEach((a) => {
    if (a.dataset.view === view) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  });
  // Opening a download beside the list leaves the list where it is.
  const still = beside.matches && view === 'downloads' && from.view === 'downloads';
  if (!still) scrolls.set(from.hash, from.view === 'downloads' && from.at.length ? 0 : window.scrollY);

  openDetail(view === 'downloads' ? at[0] || null : null);
  openFolder(view === 'remote' ? at : []);
  if (view === 'settings' && from.view !== view) fillSettings();
  if (view === 'new' && from.view !== view && window.matchMedia('(hover: hover)').matches) $('new-links').focus();
  renderHead();
  if (!still) window.scrollTo(0, scrolls.get(here.hash) || 0);
}
window.addEventListener('hashchange', show);
beside.addListener(() => renderHead());

function renderHead() {
  const { view, at } = here;
  const alone = view === 'downloads' && at.length > 0 && !beside.matches;
  const folder = view === 'remote' && at.length > 0;
  $('title').textContent = alone ? 'Download' : folder ? at[at.length - 1] : VIEWS[view];
  $('back').hidden = !(alone || folder);
  $('job-tools').hidden = view !== 'downloads' || alone || state.jobs.size === 0;
  $('browse-tools').hidden = !folder;
  document.title = view === 'downloads' ? 'godl' : $('title').textContent + ' – godl';
}
$('back').addEventListener('click', goUp);

// The section already on show goes back to its top.
document.querySelectorAll('.nav a').forEach((a) => a.addEventListener('click', () => {
  if (a.getAttribute('href') === here.hash) window.scrollTo(0, 0);
}));

// How much fits depends on what else is open, not only on the screen.
if (window.ResizeObserver) {
  const watch = (node, apply) => new ResizeObserver(([e]) => apply(e.contentRect.width)).observe(node);
  watch($('head'), (w) => $('head').classList.toggle('tight', w < 620));
  watch($('list'), (w) => $('list').classList.toggle('wide', w >= 900));
}

// Where there's no room for a search box it opens over the header.
for (const id of ['job-find', 'browse-find']) {
  const box = $(id), input = box.querySelector('input');
  input.addEventListener('focus', () => box.classList.add('open'));
  input.addEventListener('blur', () => box.classList.toggle('open', !!input.value));
}

// ---------- live feed ----------

let feed = null;
function leaveFeed() {
  if (feed) feed.close();
  feed = null;
}
function connectFeed() {
  if (feed || state.left) return;
  feed = new EventSource('api/events');
  feed.onmessage = (e) => {
    banner('');
    const data = JSON.parse(e.data);
    applyJobs(data.jobs || []);
    applyShare(data.share);
  };
  feed.onerror = () => banner('Lost the connection to godl. Trying again…');
}
// A hidden page needs no updates, and with nobody watching the daemon
// stops making them.
document.addEventListener('visibilitychange', () => {
  if (!document.hidden) { connectFeed(); return; }
  leaveFeed();
  trace.length = 0;
});

// ---------- selecting from a list ----------
//
// Tick a box, and shift-click another to tick (or untick) everything in
// between. Whether shift is held is noted on pointerdown: the click that a
// <label> passes on to its box doesn't reliably say.

let shiftHeld = false;
document.addEventListener('pointerdown', (e) => { shiftHeld = e.shiftKey; }, true);
document.addEventListener('keydown', (e) => { if (e.key === ' ' || e.key === 'Enter') shiftHeld = e.shiftKey; }, true);

// A ring shows where the keyboard is; after a tap it's only in the way.
document.addEventListener('keydown', () => document.documentElement.classList.add('keys'), true);
document.addEventListener('pointerdown', () => document.documentElement.classList.remove('keys'), true);

// Sets everything from the last one touched to this one, or this one
// alone if shift isn't held.
function setRange(order, last, key, on, set) {
  const a = order.indexOf(last), b = order.indexOf(key);
  if (!shiftHeld || a < 0 || b < 0) { set(key, on); return; }
  for (let i = Math.min(a, b); i <= Math.max(a, b); i++) set(order[i], on);
}

// Changes only what differs, so that a feed twice a second over a long
// list touches almost nothing in the page.
function set(row, key, value, apply) {
  if (row.last[key] === value) return;
  row.last[key] = value;
  apply(value);
}

// ---------- downloads ----------

const WORDS = { active: 'Downloading', queued: 'Waiting', paused: 'Paused', seeding: 'Seeding', failed: 'Failed', completed: 'Finished', canceled: 'Canceled' };
const over = (j) => j.status === 'completed' || j.status === 'canceled';

function jobName(j) {
  if (j.name) return j.name;
  if (j.type === 'webdav') return base(j.source.split(':').slice(1).join(':')) || j.source;
  if (j.type === 'url' && base(j.output)) return base(j.output);
  if (j.type === 'torrent') {
    const m = /[?&]dn=([^&]+)/.exec(j.source);
    if (m) { try { return decodeURIComponent(m[1].replace(/\+/g, ' ')); } catch { /* fall through */ } }
    // One that was sent or fetched is kept under a name of godl's making.
    if (!j.source.startsWith('magnet:')) return base(j.source).replace(/\.torrent$/i, '').replace(/^[0-9a-f]{8}-/, '');
  }
  return j.source.replace(/^https?:\/\/(www\.)?/, '');
}

function jobFrom(j) {
  if (j.type === 'torrent') return j.via === 'torbox' ? 'Torrent, by way of TorBox' : 'Torrent';
  if (j.type === 'webdav') return j.source.split(':')[0];
  const m = /^[a-z]+:\/\/(?:[^@/]*@)?(?:www\.)?([^/:?#]+)/i.exec(j.source);
  return m ? m[1] : j.source;
}

function jobIcon(j) {
  const type = typeOf(jobName(j));
  if (j.type === 'social') return type === 'note' ? type : 'film';
  return type || (j.type === 'torrent' ? 'torrent' : j.type === 'webdav' && j.source.endsWith('/') ? 'folder' : 'file');
}

// Whether there's something to play, going by its files if they're known.
// A torrent plays while it's still arriving, but not by way of TorBox,
// whose files come one after another.
function playable(j, files) {
  const type = jobIcon(j);
  if (files && files.length ? !files.some((f) => isMedia(typeOf(f.path))) : !isMedia(type) && type !== 'torrent') return false;
  return j.status === 'completed' || j.status === 'seeding' || (j.type === 'torrent' && j.status === 'active' && j.total > 0 && j.via !== 'torbox');
}
const play = (j) => openPlayer({ kind: 'job', job: j.id }, jobName(j), j.id);

// In the Android app a finished file is opened by whichever app the phone
// has for it. This is where the one file of a download is, or "".
function phoneFile(j) {
  if (!state.info.android || j.status !== 'completed') return '';
  return j.type === 'url' ? j.output : typeOf(jobName(j)) ? j.output + '/' + jobName(j) : '';
}
const openFile = (path) => (location.href = 'godl-open:' + encodeURIComponent(path));

// What a running job is busy with, if it isn't downloading yet.
function busy(j) {
  if (j.status !== 'active' || !j.phase || j.phase === 'from TorBox') return '';
  return j.phase[0].toUpperCase() + j.phase.slice(1);
}
// How much of it is there, or null if there's no telling.
const partOf = (j) => (j.total > 0 ? Math.min(1, j.done / j.total).toFixed(4) : j.status === 'active' ? null : '0');
const sofar = (j) => (j.total > 0 ? percent(j.done, j.total) + ' of ' + bytes(j.total) : j.done > 0 ? bytes(j.done) + ' so far' : '');

// yt-dlp's advice on signing in is meant for a command line.
function whyFailed(j) {
  const [what, advice] = (j.error || '').split(/\.? +Use --(?=cookies|username|netrc)/);
  if (advice === undefined) return what;
  return what + '. The site wants you signed in for this' + (state.info.android ? ', which the app can’t do yet.'
    : ': add it again, and under “More options” name the browser you’re signed in with.');
}

function jobLine(j) {
  const word = WORDS[j.status];
  switch (j.status) {
    case 'active':
      return busy(j) || (j.done || j.speed ? joined([sofar(j), j.speed > 0 && rate(j.speed), j.eta >= 0 && span(j.eta) + ' left']) : 'Starting…');
    case 'seeding': return joined([word, 'ratio ' + (j.ratio || 0).toFixed(2), j.upload > 0 && rate(j.upload) + ' up']);
    case 'completed': return joined([word, j.total > 0 && bytes(j.total)]);
    case 'failed': return j.error ? word + ': ' + whyFailed(j) : word;
    default: return joined([word, j.done > 0 && sofar(j)]);
  }
}

// One that failed part of the way goes on from there; trying again starts
// it over.
const resumable = (j) => j.status === 'paused' || (j.status === 'failed' && j.done > 0 && !(j.total > 0 && j.done >= j.total));

// The thing most likely wanted of a download: [action, label, pictogram].
function nextStep(j) {
  if (j.status === 'active' || j.status === 'queued') return ['pause', 'Pause', 'pause'];
  if (j.status === 'seeding') return ['cancel', 'Stop seeding', 'stop'];
  if (resumable(j)) return ['resume', 'Resume', 'godl'];
  return over(j) && j.status !== 'canceled' ? null : ['retry', 'Try again', 'retry'];
}

function makeRow(j) {
  const name = el('a', { class: 'name', href: address('downloads', j.id) });
  const check = el('input', { type: 'checkbox' });
  const pic = icon('file', 'pic');
  const line = el('span', { class: 'r-line' }), sub = el('span', { class: 'r-sub' });
  const cell = (cls) => el('span', { class: 'r-cell ' + cls });
  const status = cell('r-status'), size = cell('r-size num'), speed = cell('r-speed num'), left = cell('r-left num');
  const acts = el('div', { class: 'r-acts' });
  const bar = el('div', { class: 'bar', 'aria-hidden': 'true' });
  const li = el('li', { class: 'row' },
    el('label', { class: 'tile' }, check, pic, icon('check', 'tick')),
    name, line, sub, status, size, speed, left, acts, bar);
  check.addEventListener('click', () => selectJob(j.id, check.checked));
  name.addEventListener('click', (e) => {
    if (e.ctrlKey || e.metaKey) return;
    if (state.selecting || e.shiftKey) { e.preventDefault(); selectJob(j.id, !state.selected.has(j.id)); return; }
    // Looking from one to the next isn't worth a step back each.
    if (here.at.length && beside.matches) { e.preventDefault(); go(address('downloads', j.id), true); }
  });
  return { li, name, check, pic, line, sub, status, size, speed, left, acts, bar, last: {} };
}

function updateRow(row, j) {
  const known = j.total > 0;
  set(row, 'name', jobName(j), (v) => { row.name.textContent = v; row.name.title = v; row.check.setAttribute('aria-label', 'Select ' + v); });
  set(row, 'icon', jobIcon(j), (v) => setIcon(row.pic, v));
  set(row, 'line', jobLine(j), (v) => (row.line.textContent = v));
  set(row, 'sub', (j.status === 'failed' && whyFailed(j)) || busy(j) || jobFrom(j), (v) => { row.sub.textContent = v; row.sub.title = v; });
  set(row, 'word', j.status === 'active' && known ? percent(j.done, j.total) : WORDS[j.status], (v) => (row.status.textContent = v));
  set(row, 'size', known ? bytes(j.total) : j.done > 0 ? bytes(j.done) : '', (v) => (row.size.textContent = v));
  set(row, 'speed', j.status === 'seeding' ? (j.upload > 0 ? rate(j.upload) + ' up' : '') : j.speed > 0 ? rate(j.speed) : '', (v) => (row.speed.textContent = v));
  set(row, 'left', j.status === 'active' && j.eta >= 0 ? span(j.eta) : '', (v) => (row.left.textContent = v));
  const was = row.last.status;
  set(row, 'status', j.status, (v) => {
    row.li.dataset.s = v;
    if (was === 'active' && v === 'completed') {
      row.li.classList.add('landed');
      setTimeout(() => row.li.classList.remove('landed'), 2500);
    }
  });
  set(row, 'part', partOf(j), (v) => setBar(row.bar, v));
  const step = nextStep(j), opens = !!phoneFile(j), plays = !opens && playable(j);
  set(row, 'acts', [step && step[0], opens, plays].join(), () => {
    const id = j.id, now = () => state.jobs.get(id);
    const act = (label, name, onclick, cls) => el('button', { type: 'button', class: 'ib ' + cls, 'aria-label': label, title: label, onclick }, icon(name));
    row.acts.replaceChildren();
    if (opens) row.acts.append(act('Open', 'open', () => openFile(phoneFile(now())), ''));
    if (plays) row.acts.append(act('Play', 'play', () => play(now()), 'play'));
    if (step) row.acts.append(act(step[1], step[2], () => jobAction([id], step[0]), ''));
  });
  showSelected(row, j.id);
}

function applyJobs(list) {
  state.order = list.map((j) => j.id);
  state.jobs = new Map(list.map((j) => [j.id, j]));
  const first = !state.loaded;
  state.loaded = true;
  let gone = false;
  for (const id of state.selected) if (!state.jobs.has(id)) { state.selected.delete(id); gone = true; }
  if (gone && !state.selected.size) closeLayer();
  renderJobs();
  renderMeter();
  if (first) renderHead();
  if (here.view === 'downloads' && here.at.length) {
    if (state.jobs.has(here.at[0])) renderDetail(); else goUp();
  }
}

// ---------- sorting and filtering ----------
//
// Remembered by the browser, or not if it doesn't want to. Every order
// starts the way that's usually wanted: biggest, fastest, furthest along.

const prefs = (() => { try { return JSON.parse(localStorage.getItem('godl-sort') || '{}'); } catch { return {}; } })();
function savePrefs() { try { localStorage.setItem('godl-sort', JSON.stringify(prefs)); } catch { /* not kept */ } }

const STATUS_RANK = { active: 0, queued: 1, seeding: 2, paused: 3, failed: 4, canceled: 5, completed: 6 };
const fraction = (j) => (j.total > 0 ? j.done / j.total : j.status === 'completed' ? 1 : 0);
const JOB_ORDER = {
  newest: () => 0,
  name: (a, b) => collator.compare(jobName(a), jobName(b)),
  status: (a, b) => STATUS_RANK[a.status] - STATUS_RANK[b.status],
  progress: (a, b) => fraction(b) - fraction(a),
  size: (a, b) => b.total - a.total,
  speed: (a, b) => (b.speed || 0) - (a.speed || 0),
  // Those without an estimate come after all that have one.
  eta: (a, b) => (a.eta < 0) - (b.eta < 0) || a.eta - b.eta,
};

function sortJobs(list) {
  const by = JOB_ORDER[prefs.jobs] || JOB_ORDER.newest, way = prefs.jobsRev ? -1 : 1;
  const pos = new Map(state.order.map((id, i) => [id, i]));
  const newest = (a, b) => pos.get(b.id) - pos.get(a.id);
  // Newest first where it's a tie, or equal rows would swap on every update.
  return list.sort((a, b) => way * by(a, b) || (by === JOB_ORDER.newest ? way : 1) * newest(a, b));
}

function setSort(what, by) {
  const now = prefs[what] || $(what === 'jobs' ? 'job-sort' : 'browse-sort').options[0].value;
  // The same again, or "reverse", turns it round.
  const turn = by === 'reverse' || by === now;
  Object.assign(prefs, { [what]: turn ? now : by, [what + 'Rev']: turn ? !prefs[what + 'Rev'] : false });
  savePrefs();
  showSort();
}
function showSort() {
  $('job-sort').value = prefs.jobs || 'newest';
  $('job-sort-rev').textContent = prefs.jobsRev ? 'Back to the usual order' : 'Reverse the order';
  document.querySelectorAll('.cols button').forEach((b) => {
    if (b.dataset.sort === prefs.jobs) b.setAttribute('aria-sort', prefs.jobsRev ? 'reversed' : 'usual'); else b.removeAttribute('aria-sort');
  });
  $('browse-sort').value = prefs.entries || 'name';
  $('browse-sort-rev').textContent = prefs.entriesRev ? 'Back to the usual order' : 'Reverse the order';
}
$('job-sort').addEventListener('change', (e) => { setSort('jobs', e.target.value); relistJobs(); });
document.querySelectorAll('.cols button').forEach((b) => b.addEventListener('click', () => { setSort('jobs', b.dataset.sort); relistJobs(); }));

let only = '';   // the status chosen above the list
const chips = new Map(['', ...Object.keys(WORDS)].map((s) => {
  const n = el('b');
  // Half in view isn't enough for the browser to bring it in by itself.
  const chip = el('button', { type: 'button', onclick: () => { only = s; relistJobs(); }, onfocus: () => chip.scrollIntoView({ block: 'nearest', inline: 'nearest' }) }, WORDS[s] || 'All', n);
  $('chips').append(chip);
  return [s, { chip, n, last: {} }];
}));

function renderChips() {
  const counts = {};
  for (const j of state.jobs.values()) counts[j.status] = (counts[j.status] || 0) + 1;
  // With one kind of download there's nothing to choose between.
  $('chips').hidden = !only && Object.keys(counts).length < 2;
  for (const [s, c] of chips) {
    const n = s ? counts[s] || 0 : state.jobs.size;
    set(c, 'n', n, () => (c.n.textContent = ' ' + n));
    set(c, 'hidden', !n && s !== only, (v) => (c.chip.hidden = v));
    set(c, 'on', s === only, (v) => c.chip.setAttribute('aria-pressed', String(v)));
  }
}

function pickJobs() {
  const q = $('job-filter').value.trim().toLowerCase();
  return sortJobs([...state.jobs.values()].filter((j) => (!only || j.status === only)
    && (!q || (jobName(j) + ' ' + j.source + ' ' + j.output).toLowerCase().includes(q))));
}

// Puts the rows of `jobs` into a list, moving as few as it can.
function place(ul, jobs) {
  const keep = new Set(jobs.map((j) => state.rows.get(j.id)).filter(Boolean).map((row) => row.li));
  for (const li of [...ul.children]) if (!keep.has(li)) li.remove();
  let next = ul.firstChild;
  for (const j of jobs) {
    let row = state.rows.get(j.id);
    if (!row) { row = makeRow(j); state.rows.set(j.id, row); }
    updateRow(row, j);
    if (row.li === next) next = next.nextSibling; else ul.insertBefore(row.li, next);
  }
}

const moreJobs = growing('div', renderJobs);
$('rows-done').after(moreJobs.end);

function renderJobs() {
  if (!state.loaded) return;
  const focused = document.activeElement;
  const list = state.shown = pickJobs();
  for (const [id, row] of state.rows) if (!state.jobs.has(id)) { row.li.remove(); state.rows.delete(id); }
  // Newest first, what's still going comes before what's over.
  const parted = !prefs.jobs || prefs.jobs === 'newest';
  const done = parted ? list.filter(over) : [];
  const now = parted ? list.filter((j) => !over(j)) : list;
  place($('rows-now'), now.slice(0, moreJobs.n));
  place($('rows-done'), done.slice(0, Math.max(0, moreJobs.n - now.length)));
  moreJobs.of(list.length);
  $('list').classList.toggle('many', Math.min(list.length, moreJobs.n) > STEP);
  if (focused !== document.activeElement && focused.isConnected) focused.focus({ preventScroll: true });
  $('g-done').hidden = !(now.length && done.length);
  $('cols').hidden = !list.length;
  renderChips();
  $('jobs-empty').hidden = state.jobs.size > 0;
  $('jobs-nomatch').hidden = state.jobs.size === 0 || list.length > 0;
  $('nomatch-text').textContent = $('job-filter').value.trim() ? 'No download matches “' + $('job-filter').value.trim() + '”.' : 'Nothing here is ' + (WORDS[only] || '').toLowerCase() + ' any more.';
  $('job-tools').hidden = !$('back').hidden || here.view !== 'downloads' || state.jobs.size === 0;
  renderSelection();
}
function relistJobs() {
  moreJobs.reset();
  renderJobs();
}
$('job-filter').addEventListener('input', relistJobs);
$('show-all').addEventListener('click', () => { only = ''; $('job-filter').value = ''; $('job-find').classList.remove('open'); relistJobs(); });

// ---------- selecting downloads ----------

let jobAnchor = null;
let selectingAsked = false;   // by the button, so it stays with none selected

function startSelecting() {
  if (state.selecting) return;
  state.selecting = true;
  openLayer(() => {
    state.selecting = selectingAsked = false;
    state.selected.clear();
    renderSelection();
  });
}
function selectJob(id, on) {
  startSelecting();
  setRange(state.shown.map((j) => j.id), jobAnchor, id, on, (k, v) => (v ? state.selected.add(k) : state.selected.delete(k)));
  jobAnchor = id;
  shiftHeld = false;
  if (!state.selected.size && !selectingAsked) closeLayer();
  renderSelection();
}

function showSelected(row, id) {
  set(row, 'selected', state.selected.has(id), (v) => { row.check.checked = v; row.li.classList.toggle('sel', v); });
  set(row, 'open', here.view === 'downloads' && here.at[0] === id, (v) => row.li.classList.toggle('open', v));
}

// Which of the selected an action would do something sensible to. Trying a
// finished one again deletes its file and fetches it anew, so that's only
// offered when nothing else is selected.
const FITS = {
  pause: (j) => j.status === 'active' || j.status === 'queued',
  resume: (j) => j.status === 'paused' || j.status === 'failed',
  retry: (j) => j.status === 'failed' || j.status === 'canceled',
  cancel: (j) => !over(j),
  remove: () => true,
};
function fitting(action) {
  const jobs = [...state.selected].map((id) => state.jobs.get(id)).filter(Boolean);
  const some = jobs.filter(FITS[action]);
  return some.length || action !== 'retry' || !jobs.every((j) => j.status === 'completed') ? some : jobs;
}

function renderSelection() {
  const n = state.selected.size;
  document.documentElement.classList.toggle('selecting', state.selecting);
  $('selbar').hidden = !state.selecting;
  for (const [id, row] of state.rows) showSelected(row, id);
  if (!state.selecting) return;
  const all = state.shown.length > 0 && state.shown.every((j) => state.selected.has(j.id));
  $('sel-count').textContent = n ? n + ' selected' : 'Tap what you want to select';
  $('sel-all').textContent = all ? 'Select none' : 'Select all';
  $('sel-all').dataset.all = all ? '' : '1';
  $('bulk').querySelectorAll('button').forEach((b) => (b.disabled = !fitting(b.dataset.action).length));
}
$('sel-start').addEventListener('click', () => { selectingAsked = true; startSelecting(); renderSelection(); });
$('sel-clear').addEventListener('click', closeLayer);
$('sel-all').addEventListener('click', () => {
  const on = !!$('sel-all').dataset.all;
  for (const j of state.shown) if (on) state.selected.add(j.id); else state.selected.delete(j.id);
  selectingAsked = true;
  renderSelection();
});
$('bulk').addEventListener('click', async (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  const jobs = fitting(b.dataset.action);
  if (await jobAction(jobs.map((j) => j.id), b.dataset.action)) closeLayer();
});

// ---------- acting on downloads ----------

// Says whether it was done, rather than thought better of.
async function jobAction(ids, action) {
  const jobs = ids.map((id) => state.jobs.get(id)).filter(Boolean);
  const them = jobs.length === 1 ? '“' + jobName(jobs[0]) + '”' : count(jobs.length, 'download');
  let purge = false;
  if (action === 'remove') {
    const how = await ask('Remove ' + them + '?', 'Taking ' + (jobs.length === 1 ? 'it' : 'them') + ' off the list leaves the files where they are. Deleted files can’t be brought back.', [
      ['Remove from the list', 'list', 'primary'], ['Remove and delete the files', 'files', 'danger'],
    ]);
    if (!how) return false;
    purge = how === 'files';
  } else if (action === 'retry' && jobs.some((j) => j.status === 'completed')) {
    const yes = await ask('Download ' + them + ' again?', 'The finished ' + (jobs.length === 1 ? 'file is' : 'files are') + ' replaced.', [['Download again', true, 'primary']]);
    if (!yes) return false;
  }
  try {
    const r = await api('POST', 'api/jobs/action', { ids, action, purge });
    if (r.failed.length) toast((r.failed.length > 1 ? r.failed.length + ' couldn’t be changed: ' : '') + r.failed[0].error, true);
    else if (action === 'remove') toast(jobs.length === 1 ? 'Removed' : count(jobs.length, 'download') + ' removed');
    return true;
  } catch (err) { toast(err.message, true); return false; }
}

// ---------- speed ----------
//
// The last minute and a half of everything together, or as much of it as
// the page has been open for. There's no scale beside it: pointing at a
// moment reads its speed out in place of the current one.

const SPAN = 90000;
const trace = [];   // [when, bytes per second]
let pointed = null; // where in it, from 0 to 1

function renderMeter() {
  let down = 0, up = 0, running = 0, waiting = 0, seeding = 0, left = 0;
  for (const j of state.jobs.values()) {
    down += j.speed || 0;
    up += j.upload || 0;
    if (j.status === 'active') { running++; left = j.eta < 0 || left < 0 ? -1 : Math.max(left, j.eta); }
    if (j.status === 'queued') waiting++;
    if (j.status === 'seeding') seeding++;
  }
  const on = running > 0 || (seeding > 0 && up > 0);
  $('meter').hidden = !on;
  document.documentElement.classList.toggle('has-meter', on);
  if (!on) { trace.length = 0; return; }
  const what = running ? 'down' : 'up', now = Date.now();
  if (trace.what !== what) { trace.length = 0; trace.what = what; }
  trace.push([now, running ? down : up]);
  while (trace[0][0] < now - SPAN) trace.shift();
  trace.caption = running
    ? joined([running + ' running', waiting > 0 ? waiting + ' waiting' : left > 0 && span(left) + ' left']) + (up > 0 ? '\nSending ' + rate(up) : '')
    : 'Sending · ' + seeding + ' seeding';
  drawMeter();
}

function drawMeter() {
  if (!trace.length) return;
  const [end, last] = trace[trace.length - 1], width = Math.max(end - trace[0][0], 5000);
  const top = Math.max(1, ...trace.map(([, v]) => v)) * 1.12;
  const x = (t) => 100 - ((end - t) / width) * 100, y = (v) => 100 - (v / top) * 100;
  const path = trace.map(([t, v], i) => (i ? 'L' : 'M') + x(t).toFixed(2) + ' ' + y(v).toFixed(2)).join('');
  $('m-line').setAttribute('d', path);
  $('m-area').setAttribute('d', path + 'V100H' + x(trace[0][0]).toFixed(2) + 'Z');
  let value = last, caption = trace.caption, mark = '';
  if (pointed !== null) {
    const t = end - (1 - pointed) * width;
    const near = trace.reduce((a, b) => (Math.abs(b[0] - t) < Math.abs(a[0] - t) ? b : a));
    value = near[1];
    caption = Math.round((end - near[0]) / 1000) + ' s ago';
    mark = 'M' + x(near[0]).toFixed(2) + ' 0V100';
  }
  $('m-at').setAttribute('d', mark);
  // Twice a second is too fast to read.
  if (pointed === null && drawMeter.at > end - 900) return;
  drawMeter.at = pointed === null ? end : 0;
  const [n, unit] = sized(value);
  $('m-value').textContent = n;
  $('m-unit').textContent = unit + '/s';
  $('m-cap').textContent = caption;
}
const point = (e) => {
  const r = $('m-graph').getBoundingClientRect();
  pointed = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  drawMeter();
};
const unpoint = () => { pointed = null; drawMeter.at = 0; drawMeter(); };
$('m-graph').addEventListener('pointermove', point);
$('m-graph').addEventListener('pointerdown', point);
for (const e of ['pointerleave', 'pointerup', 'pointercancel']) $('m-graph').addEventListener(e, unpoint);

// ---------- a download, opened ----------
//
// Everything there is to know and do about one, its files with it. Those
// are asked for every couple of seconds while it runs.

const D = {
  id: null,
  data: null,        // its files, from .../details
  final: '',         // the status those were last asked for in
  picks: new Map(),  // files ticked otherwise than they're being downloaded
  choice: null,      // a torrent's whole list, when it isn't running
};

function openDetail(id) {
  const was = D.id;
  document.documentElement.classList.toggle('detail-open', !!id);
  $('detail').hidden = !id;
  if (id === was) return;
  Object.assign(D, { id, data: null, final: '', choice: null });
  D.picks.clear();
  for (const [key, row] of state.rows) showSelected(row, key);
  if (!id) {
    const row = state.rows.get(was);
    if (row) row.name.focus({ preventScroll: true });
    return;
  }
  $('detail').scrollTop = 0;
  $('d-bar').replaceChildren();
  detailLast.last = {};
  $('d-files').replaceChildren();
  renderDetail();
  loadDetail();
  $('d-name').focus({ preventScroll: true });
}
$('d-close').addEventListener('click', goUp);

const detailLast = { last: {} };
function renderDetail() {
  const j = state.jobs.get(D.id);
  if (!j) return;
  const id = j.id, row = detailLast;
  $('detail').dataset.s = j.status;
  set(row, 'icon', jobIcon(j), (v) => $('d-tile').replaceChildren(icon(v)));
  set(row, 'name', jobName(j), (v) => ($('d-name').textContent = v));
  set(row, 'line', j.status === 'failed' ? WORDS.failed : jobLine(j), (v) => ($('d-line').textContent = v));
  set(row, 'error', j.status === 'failed' ? whyFailed(j) : '', (v) => { $('d-error').textContent = v; $('d-error').hidden = !v; });
  set(row, 'part', partOf(j), (v) => setBar($('d-bar'), v));

  const step = nextStep(j), opens = phoneFile(j), plays = !opens && playable(j, D.data && D.data.files);
  set(row, 'acts', [j.status, step && step[0], opens, plays].join(), () => {
    const acts = [];
    const add = (label, name, action, cls) => acts.push(button(label, name, () => jobAction([id], action), cls));
    if (opens) acts.push(button('Open', 'open', () => openFile(opens), 'primary'));
    if (plays) acts.push(button('Play', 'play', () => play(state.jobs.get(id)), over(j) ? 'primary' : ''));
    if (step) add(step[1], step[2], step[0], step[0] === 'resume' || step[0] === 'retry' ? 'primary' : '');
    if (j.status === 'completed') add('Download again', 'retry', 'retry');
    else if (step && step[0] === 'resume') add('Start over', 'retry', 'retry');
    if (!over(j) && j.status !== 'seeding') add('Cancel', 'stop', 'cancel');
    add('Remove', 'trash', 'remove', 'danger');
    $('d-acts').replaceChildren(...acts);
  });
  set(row, 'facts', [j.source, j.output, j.via].join('\n'), () => {
    const fact = (name, ...value) => [el('dt', { text: name }), el('dd', {}, ...value)];
    // Where godl keeps a .torrent it was handed is of no interest.
    const given = j.type === 'torrent' && /[\\/]uploads[\\/][0-9a-f]{8}-([^\\/]+)$/.exec(j.source);
    const copy = el('button', { type: 'button', text: 'Copy', onclick: async () => {
      if (await copyText(j.source)) { copy.textContent = 'Copied'; setTimeout(() => (copy.textContent = 'Copy'), 1800); }
    } });
    $('d-facts').replaceChildren(
      ...fact(j.type === 'webdav' ? 'On the server' : j.via === 'torbox' ? 'From, by way of TorBox' : 'From', given ? given[1] : j.source, ' ', /^(https?|magnet):/i.test(j.source) ? copy : ''),
      ...fact('Saved to', j.output || '—'),
      ...fact('Added', new Date(j.created * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })));
  });
  if (D.data) renderFiles();
}

async function loadDetail() {
  const id = D.id, j = state.jobs.get(id);
  if (!id || D.choice) return;
  // A finished one's files don't change; no need to keep asking.
  if (j && j.status === D.final && (over(j) || j.status === 'failed')) return;
  let data;
  try {
    data = await api('GET', 'api/jobs/' + encodeURIComponent(id) + '/details');
  } catch (err) {
    data = { files: [], note: err.message };
  }
  if (D.id !== id) return;
  D.data = data;
  D.final = j ? j.status : '';
  renderDetail();
}
setInterval(() => { if (!document.hidden) loadDetail(); }, 2000);

// ---------- lists of files ----------

function commonFolder(paths) {
  let dir = paths[0].slice(0, paths[0].lastIndexOf('/') + 1);
  for (const p of paths) while (!p.startsWith(dir)) dir = dir.slice(0, dir.lastIndexOf('/', dir.length - 2) + 1);
  return dir;
}

function fileText(f) {
  if (!(f.length > 0)) return f.done > 0 ? bytes(f.done) + ' so far' : '';
  return f.done > 0 && f.done < f.length && !f.skipped ? percent(f.done, f.length) + ' of ' + bytes(f.length) : bytes(f.length);
}

// Files with how far each has got, and with boxes to tick if `choose` is
// given, which hears of every one that's changed, or opened by `open`.
// Torrents hold them in any order; by name they can be found. Updated in
// place: there can be thousands, asked for every two seconds.
function fileList(choose, open) {
  const where = el('p', { class: 'f-in' }), ul = el('ul', { class: 'files' });
  let rows = [], files = [], order = [], paths = [], anchor = null, dir = '', shown = null;
  const more = growing('li', () => shown && list.show(...shown));
  const make = (f, i) => {
    const rest = f.path.slice(dir.length), cut = rest.lastIndexOf('/') + 1;
    const name = el('span', {}, cut ? el('em', { text: rest.slice(0, cut) }) : null, rest.slice(cut));
    const text = el('small'), bar = el('div', { class: 'bar', 'aria-hidden': 'true' });
    const box = choose ? el('input', { type: 'checkbox' }) : null;
    if (box) {
      box.addEventListener('click', () => {
        setRange(files.map((_, k) => k), anchor, i, box.checked, (k, v) => choose(files[k], v));
        anchor = i;
        shiftHeld = false;
        choose(null);
      });
    }
    const inner = open ? el('button', { type: 'button', onclick: () => open(files[i]) }, name, text, icon('open')) : el(box ? 'label' : 'div', {}, box, name, text);
    return { li: el('li', { class: 'file' }, inner, bar), box, text, bar, last: {} };
  };
  const list = {
    nodes: [where, ul],
    show(all, on, changed) {
      shown = [all, on, changed];
      const same = paths.length === all.length && paths.every((p, i) => p === all[i].path);
      if (!same) {
        paths = all.map((f) => f.path);
        order = paths.map((_, i) => i).sort((a, b) => collator.compare(paths[a], paths[b]));
        dir = all.length > 1 ? commonFolder(paths) : (/^.*\//.exec(paths[0]) || [''])[0];
        where.textContent = dir ? 'In ' + dir : '';
        where.hidden = !dir;
        anchor = null;
        rows = [];
        more.reset();
        ul.classList.toggle('long', all.length > 100);
        ul.replaceChildren(more.end);
      }
      files = order.map((i) => all[i]);
      const next = files.slice(rows.length, more.n).map((f, i) => make(f, rows.length + i));
      rows.push(...next);
      more.end.before(...next.map((r) => r.li));
      more.of(files.length);
      rows.forEach((row, i) => {
        const f = files[i], wanted = !on || on(f), part = f.length > 0 ? (f.done || 0) / f.length : 0;
        set(row, 'text', fileText(f), (v) => (row.text.textContent = v));
        set(row, 'part', part > 0 && part < 1 ? part.toFixed(4) : '0', (v) => setBar(row.bar, v));
        set(row, 'off', !wanted || (!on && !!f.skipped), (v) => row.li.classList.toggle('off', v));
        set(row, 'changed', !!changed && changed(f), (v) => row.li.classList.toggle('changed', v));
        if (row.box) set(row, 'on', wanted, (v) => (row.box.checked = v));
        if (row.box && row.box.checked !== wanted) row.box.checked = wanted;
      });
    },
  };
  return list;
}

const sizeOf = (files) => files.reduce((n, f) => n + Math.max(0, f.length), 0);

function renderFiles() {
  const j = state.jobs.get(D.id), box = $('d-files');
  if (!j) return;
  // A running torrent's list is all of it, so files are ticked on and off
  // right there. Otherwise its list is fetched to choose from.
  const files = (D.choice || D.data).files || [], whole = !D.choice && j.type === 'torrent' && D.data.live;
  const live = whole && files.length > 1, choosing = !!D.choice || live;
  const others = j.type === 'torrent' && !choosing && !(whole && files.length);
  if (!choosing) D.picks.clear();
  // One file with the download's own name says nothing new.
  box.hidden = !choosing && !others && files.length === 1 && base(files[0].path) === jobName(j);
  const wants = (f) => (D.picks.has(f.index) ? D.picks.get(f.index) : !f.skipped);
  const want = (f, v) => { if (v === !f.skipped) D.picks.delete(f.index); else D.picks.set(f.index, v); };
  // Changes that have taken effect since aren't changes any more.
  if (live) files.forEach((f) => { if (D.picks.has(f.index)) want(f, D.picks.get(f.index)); });

  // Built once for each of these, then only filled in.
  const opens = !choosing && state.info.android && j.status === 'completed';
  const kind = [D.id, choosing, !!D.choice, others, opens].join();
  if (box.dataset.kind !== kind || !box.children.length) {
    box.dataset.kind = kind;
    const list = fileList(choosing ? (f, v) => (f ? want(f, v) : renderFiles()) : null, opens ? (f) => openFile(j.output + '/' + f.path) : null);
    const all = (v) => () => { D.view.files.forEach((f) => D.view.want(f, v)); renderFiles(); };
    const sum = el('strong');
    const head = el('div', { class: 'f-head' }, sum,
      choosing ? button('All', '', all(true), 'quiet') : null,
      choosing ? button('None', '', all(false), 'quiet') : null,
      others ? button('Choose files…', '', startChoosing, 'quiet') : null);
    const note = el('p', { class: 'hint' }), text = el('p'), msg = el('p', { class: 'msg', role: 'status' });
    const apply = button('', '', applyChoice, 'primary');
    const bar = el('div', { class: 'apply' }, text, el('div', { class: 'acts' }, apply, button(D.choice ? 'Cancel' : 'Undo', '', stopChoosing)), msg);
    D.view = { list, sum, note, text, msg, apply, bar };
    box.replaceChildren(head, note, bar, ...list.nodes);
  }
  const v = D.view;
  v.files = files;
  v.want = want;
  v.wants = wants;
  const chosen = files.filter(wants), done = files.filter((f) => f.length > 0 && f.done >= f.length).length;
  v.sum.textContent = D.choice || !files.length ? 'Files' : joined([count(files.length, 'file'), sizeOf(chosen) > 0 && bytes(sizeOf(chosen)), files.length > 1 && done > 0 && done < files.length && done + ' finished']);
  v.note.textContent = (D.choice ? D.choice.note : D.data.note) || '';
  v.note.hidden = !v.note.textContent;
  v.bar.hidden = !(D.choice ? files.length : D.picks.size);
  v.text.textContent = chosen.length ? count(chosen.length, 'file') + ' of ' + files.length + ' will be downloaded, ' + bytes(sizeOf(chosen)) + '.' : 'Tick at least one file.';
  v.apply.textContent = D.choice ? 'Download ' + count(chosen.length, 'file') : 'Apply';
  v.apply.disabled = !chosen.length || D.applying;
  v.list.nodes.forEach((n) => (n.hidden = !files.length));
  if (files.length) v.list.show(files, choosing ? wants : null, (f) => D.picks.has(f.index));
}

async function startChoosing() {
  const id = D.id, j = state.jobs.get(id);
  D.picks.clear();
  D.choice = { files: [], note: j.status !== 'active' && j.source.startsWith('magnet:') ? 'Asking other people for the list of files. That can take a minute…' : 'Getting the list of files…' };
  renderFiles();
  let choice;
  try {
    const r = await api('GET', 'api/jobs/' + encodeURIComponent(id) + '/torrent-choice');
    choice = { files: r.files, note: j.status === 'completed' || j.status === 'seeding'
      ? 'This torrent has finished. It starts again to fetch what you add; files already here aren’t downloaded twice.'
      : 'What’s already here of the files you leave out is kept.' };
  } catch (err) { choice = null; toast('Couldn’t list the files: ' + err.message, true); }
  if (D.id !== id || !D.choice) return;
  D.choice = choice;
  renderFiles();
}
function stopChoosing() {
  D.choice = null;
  D.picks.clear();
  D.final = '';
  renderFiles();
  loadDetail();
}
async function applyChoice() {
  const { files, wants, msg } = D.view, on = [];
  for (const f of files) on[f.index] = wants(f);
  D.applying = true;
  say(msg, 'Applying…');
  try {
    await api('POST', 'api/jobs/' + encodeURIComponent(D.id) + '/select', { torrent_files: selectionSpec(Array.from(on, Boolean)) });
    D.applying = false;
    say(msg, '');
    stopChoosing();
  } catch (err) {
    D.applying = false;
    renderFiles();
    say(msg, err.message, 'err');
  }
}

// A choice as --files takes it: runs of files as ranges ("1-40,43"), or
// "" for every file.
function selectionSpec(on) {
  if (on.every(Boolean)) return '';
  const parts = [];
  for (let i = 0; i < on.length; i++) {
    if (!on[i]) continue;
    let k = i;
    while (k + 1 < on.length && on[k + 1]) k++;
    parts.push(i === k ? String(i + 1) : (i + 1) + '-' + (k + 1));
    i = k;
  }
  return parts.join(',');
}

// ---------- adding a download ----------

const KINDS = {
  url: { hint: 'Any file on the web, saved as it is.', links: 'Links, one per line', output: 'Save to', submit: 'Start download' },
  social: { hint: 'Video or sound from YouTube and the many other sites that yt-dlp knows.', links: 'Links, one per line', output: 'Save to folder', submit: 'Start download' },
  torrent: { hint: 'A magnet link, or a .torrent file or a link to one.', links: 'Links, one per line', output: 'Save to folder', submit: 'Start download' },
  watch: { hint: 'Plays here in the page, without saving it.', links: 'Link', submit: 'Watch' },
};
// Sites whose links are to pages with a video, as each site's own Share
// gives them. For others there's the choice.
const VIDEO_SITES = ('youtube.com youtu.be vimeo.com dailymotion.com dai.ly twitch.tv kick.com tiktok.com instagram.com facebook.com fb.watch '
  + 'twitter.com x.com bsky.app reddit.com redd.it pinterest.com pin.it snapchat.com linkedin.com 9gag.com vk.com vkvideo.ru '
  + 'ok.ru weibo.com douyin.com xiaohongshu.com likee.video soundcloud.com bandcamp.com mixcloud.com jiosaavn.com bilibili.com '
  + 'b23.tv nicovideo.jp rumble.com odysee.com bitchute.com streamable.com loom.com ted.com').split(' ');
function isVideo(link) {
  const [, host, path] = /^https?:\/\/([\w.-]+)([^?#]*)/i.exec(link) || [];
  return !!host && VIDEO_SITES.some((s) => ('.' + host.toLowerCase()).endsWith('.' + s)) && !/\.(jpe?g|png|gif|webp)$/i.test(path);
}
const isTorrent = (s) => /^magnet:|\.torrent([?#]|$)/i.test(s);
const kindOf = (link) => (isTorrent(link) ? 'torrent' : isVideo(link) ? 'social' : 'url');

let kind = 'url';
let kindChosen = false;   // by hand; until then the links decide

// .torrent files handed over here. godl has them by now, under names of
// its own making; what's shown is what they were called.
let given = [];   // {name, path}
const newLinks = () => [...given.map((g) => g.path), ...lines($('new-links').value)];
function renderGiven() {
  $('new-given').replaceChildren(...given.map((g) => el('li', {}, icon('torrent'), el('span', { text: g.name }),
    el('button', { type: 'button', class: 'ib', 'aria-label': 'Leave out ' + g.name, title: 'Leave out', onclick: () => {
      given = given.filter((x) => x !== g);
      renderGiven();
      linksChanged();
    } }, icon('close')))));
}

// How a torrent is downloaded is only a question once there's a TorBox
// key. The settings answer it until it's answered here.
let viaTouched = false;
const viaChoice = () => ($('torrent-via').hidden ? '' : $('via-torbox').checked ? 'torbox' : 'p2p');
function renderVia() {
  const s = state.info.settings;
  $('torrent-via').hidden = !s.torbox_key_set;
  if (!s.torbox_key_set) $('via-p2p').checked = true;
  else if (!viaTouched) $(s.torbox_default ? 'via-torbox' : 'via-p2p').checked = true;
  // Seeding is all there is under More options for a torrent, and TorBox
  // torrents aren't seeded from here.
  $('adv').hidden = kind === 'torrent' && viaChoice() === 'torbox';
  if (viaChoice() !== 'torbox') say($('torbox-cached'), '');
}
document.querySelectorAll('#torrent-via input').forEach((r) => r.addEventListener('change', () => { viaTouched = true; renderVia(); checkCached(); }));

// Says when TorBox already has the torrent, as it's then ready at once.
let cachedSeq = 0;
async function checkCached() {
  const [source, more] = newLinks(), note = $('torbox-cached'), seq = ++cachedSeq;
  if (kind !== 'torrent' || viaChoice() !== 'torbox' || !source || more || !isTorrent(source)) { say(note, ''); return; }
  say(note, 'Asking TorBox…');
  try {
    const r = await api('POST', 'api/torbox/cached', { source });
    if (seq !== cachedSeq) return;
    if (r.cached) say(note, 'TorBox already has this one: it’s ready straight away.', 'ok');
    else say(note, 'TorBox doesn’t have this one yet: it fetches it first.');
  } catch { if (seq === cachedSeq) say(note, ''); }
}

function setKind(k) {
  kind = k;
  const t = KINDS[k], links = newLinks();
  document.querySelectorAll('#new-kind button').forEach((b) => b.setAttribute('aria-checked', String(b.dataset.kind === k)));
  const mixed = !kindChosen && new Set(links.map(kindOf)).size > 1;
  $('new-hint').textContent = mixed ? 'Files, videos and torrents together: each is fetched its own way.' : t.hint;
  $('links-label').textContent = t.links;
  $('output-label').textContent = t.output || '';
  $('f-quality').hidden = !(k === 'social' || k === 'watch');
  $('f-watch-cookies').hidden = k !== 'watch';
  $('torrent-extra').hidden = k !== 'torrent';
  $('dl-fields').hidden = k === 'watch';
  document.querySelectorAll('#adv > div').forEach((d) => (d.hidden = !d.className.split(' ').includes('kind-' + k)));
  renderVia();
  renderPick();
}
document.querySelectorAll('#new-kind button').forEach((b) => b.addEventListener('click', () => { kindChosen = true; setKind(b.dataset.kind); linksChanged(); }));

// The files of the one torrent entered, fetched as soon as it is, all of
// them ticked.
let picked = null;   // {source, path, name, files, off}
let pickSeq = 0;     // the latest request; answers to earlier ones are dropped
let pickView = null;

async function loadPick() {
  const srcs = kind === 'torrent' ? newLinks() : [], source = srcs[0], note = $('torrent-status');
  if (srcs.length !== 1 || !isTorrent(source)) {
    pickSeq++;
    picked = null;
    say(note, srcs.length > 1 ? 'Each of these downloads all its files. Add them one at a time to choose.' : '');
    renderPick();
    return;
  }
  if (picked && picked.source === source) return;
  const seq = ++pickSeq;
  picked = null;
  renderPick();
  say(note, source.startsWith('magnet:') ? 'Asking other people for the list of files. That can take a minute; you can also start without it.' : 'Reading the torrent…');
  try {
    const r = await api('POST', 'api/torrent/files', { source });
    if (seq !== pickSeq) return;
    picked = { source, path: r.source, name: r.name, files: r.files, off: new Set() };
    say(note, r.files.length === 1 ? r.name + ', ' + bytes(r.files[0].length) : '');
  } catch (err) {
    if (seq === pickSeq) say(note, 'Couldn’t list its files: ' + err.message, 'err');
  }
  renderPick();
}

function renderPick() {
  const box = $('torrent-pick'), some = picked && picked.files.length > 1 && kind === 'torrent';
  box.hidden = !some;
  if (some && (!pickView || pickView.of !== picked)) {
    const p = picked, all = (v) => () => { p.files.forEach((f) => (v ? p.off.delete(f.index) : p.off.add(f.index))); renderPick(); };
    const list = fileList((f, v) => { if (!f) renderPick(); else if (v) p.off.delete(f.index); else p.off.add(f.index); });
    pickView = { of: p, list, sum: el('strong') };
    box.replaceChildren(el('div', { class: 'f-head' }, pickView.sum, button('All', '', all(true), 'quiet'), button('None', '', all(false), 'quiet')), ...list.nodes);
  }
  const on = some ? picked.files.filter((f) => !picked.off.has(f.index)) : null;
  if (some) {
    pickView.sum.textContent = on.length + ' of ' + count(picked.files.length, 'file') + ' · ' + bytes(sizeOf(on));
    pickView.list.show(picked.files, (f) => !picked.off.has(f.index));
  }
  $('new-submit').textContent = KINDS[kind].submit + (some && picked.off.size && on.length ? ' of ' + count(on.length, 'file') : '');
  $('new-submit').disabled = !!some && !on.length;
}

let linksTimer = null;
function linksChanged() {
  const links = newLinks();
  if (!links.length && kind !== 'watch') kindChosen = false;
  if (!kindChosen && links.length) {
    const kinds = new Set(links.map(kindOf));
    setKind(kinds.size === 1 ? kindOf(links[0]) : 'url');
  }
  say($('new-msg'), '');
  // Typing and pasting settle first.
  clearTimeout(linksTimer);
  linksTimer = setTimeout(() => { loadPick(); checkCached(); }, 500);
}
$('new-links').addEventListener('input', linksChanged);

// Puts links into the form, leaving what's there. The Android app calls
// this with what another app shared.
function takeLinks(text) {
  const box = $('new-links'), have = lines(box.value);
  if (!newLinks().length) kindChosen = false;
  box.value = [...have, ...lines(text).filter((l) => !have.includes(l))].join('\n');
  go('#new');
  linksChanged();
}
window.godlShare = takeLinks;

async function takeTorrent(file) {
  go('#new');
  say($('new-msg'), 'Reading ' + file.name + '…');
  try {
    const r = await api('POST', 'api/torrent/upload?name=' + encodeURIComponent(file.name), file, true);
    if (!newLinks().length) kindChosen = false;
    if (!given.some((g) => g.path === r.path)) given.push({ name: file.name, path: r.path });
    renderGiven();
    linksChanged();
  } catch (err) { say($('new-msg'), file.name + ': ' + err.message, 'err'); }
}
$('torrent-file').addEventListener('change', async (e) => {
  for (const f of [...e.target.files]) await takeTorrent(f);
  e.target.value = '';
});

$('paste').addEventListener('click', async () => {
  try {
    const text = await navigator.clipboard.readText();
    if (text.trim()) takeLinks(text); else toast('There’s nothing to paste', true);
  } catch {
    $('new-links').focus();
    toast('The browser didn’t allow that. Paste into the box instead.', true);
  }
});

// Links and .torrent files can be pasted or dropped anywhere on the page.
const typing = (e) => inField(e.target) || !$('player').hidden || $('ask').open;
const linksIn = (data) => {
  const text = data.getData('text/uri-list') || data.getData('text/plain') || '';
  return lines(text).filter((l) => /^(https?:\/\/|magnet:)/i.test(l)).join('\n');
};
function takeData(data) {
  const torrents = [...data.files].filter((f) => /\.torrent$/i.test(f.name)), links = linksIn(data);
  torrents.forEach(takeTorrent);
  if (!torrents.length && links) takeLinks(links);
  return torrents.length > 0 || !!links;
}
document.addEventListener('paste', (e) => { if (!typing(e) && takeData(e.clipboardData)) e.preventDefault(); });
let dragging = null;
document.addEventListener('dragover', (e) => {
  const kinds = [...e.dataTransfer.types];
  if (!kinds.includes('Files') && !kinds.includes('text/uri-list')) return;
  e.preventDefault();
  $('dropzone').hidden = false;
  clearTimeout(dragging);
  dragging = setTimeout(() => ($('dropzone').hidden = true), 300);   // left the window
});
document.addEventListener('drop', (e) => {
  $('dropzone').hidden = true;
  if (e.target.tagName === 'TEXTAREA' && !e.dataTransfer.files.length) return;
  e.preventDefault();
  if (!takeData(e.dataTransfer)) toast('That isn’t a link or a .torrent file', true);
});

function newJobs(type, links) {
  const body = { type, links, output: $('new-output').value.trim(), rate: $('new-rate').value.trim() };
  // Options are for the kind of download they're shown with.
  if (type === 'social') body.preset = $('new-preset').value;
  if (type === 'torrent') body.via = viaChoice();
  if (type !== kind) return body;
  if (type === 'url') Object.assign(body, { concurrency: +$('new-conc').value || 4, sha256: $('new-sha').value.trim() });
  if (type === 'social') Object.assign(body, { format: $('new-format').value.trim(), cookies_from_browser: $('new-browser').value.trim() });
  if (type !== 'torrent') Object.assign(body, { headers: lines($('new-headers').value), cookie: $('new-cookie').value.trim(), cookies_file: $('new-cookies-file').value.trim() });
  if (type === 'torrent') {
    if (picked) {
      body.links = [picked.path];
      body.torrent_files = selectionSpec(picked.files.map((f) => !picked.off.has(f.index)));
    }
    if (body.via !== 'torbox') Object.assign(body, { seed_ratio: +$('new-seed-ratio').value || 0, seed_time: $('new-seed-time').value.trim() });
  }
  return body;
}

$('new-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const links = kind === 'watch' ? lines($('new-links').value) : newLinks(), msg = $('new-msg');
  if (!links.length) { say(msg, 'Paste a link first.', 'err'); $('new-links').focus(); return; }
  if (kind === 'watch') {
    const quality = { '1080p': 1080, '720p': 720, '480p': 480, worst: 360 }[$('new-preset').value] || 0;
    prefs.watchCookies = $('watch-cookies').value.trim();
    savePrefs();
    openPlayer({ kind: 'link', link: links[0], quality, cookies: prefs.watchCookies }, links[0]);
    return;
  }
  const sorted = new Map();
  for (const l of links) { const k = kindChosen ? kind : kindOf(l); sorted.set(k, [...(sorted.get(k) || []), l]); }
  $('new-submit').disabled = true;
  say(msg, 'Starting…');
  let started = 0;
  const failed = [], left = [];
  for (const [type, some] of sorted) {
    try {
      const r = await api('POST', 'api/jobs', newJobs(type, some));
      started += r.started.length;
      for (const f of r.failed) { failed.push(f.error); left.push(...(some.length === 1 ? some : [f.source])); }
    } catch (err) { failed.push(err.message); left.push(...some); }
  }
  $('new-submit').disabled = false;
  // What didn't work stays, to be put right.
  $('new-links').value = left.filter((l) => !given.some((g) => g.path === l)).join('\n');
  given = given.filter((g) => left.includes(g.path));
  renderGiven();
  if (failed.length) {
    say(msg, (started ? count(started, 'download') + ' started. ' + failed.length + ' didn’t: ' : '') + failed[0], 'err');
    return;
  }
  say(msg, '');
  picked = null;
  kindChosen = false;
  $('new-sha').value = '';
  linksChanged();
  setKind('url');
  toast(started === 1 ? 'Download started' : started + ' downloads started');
  go('#downloads');
});

// ---------- servers ----------

function renderConnections() {
  const conns = state.info.connections;
  $('conn-empty').hidden = conns.length > 0 || !$('conn-form').hidden;
  $('conn-list').replaceChildren(...conns.map((c) => el('li', { class: 'row' },
    el('span', { class: 'tile plain' }, icon('server')),
    el('a', { class: 'name', href: address('remote', c.name), text: c.name }),
    el('span', { class: 'r-line one', text: joined([c.url.replace(/^https?:\/\//, ''), c.username]) }),
    el('div', { class: 'r-acts' }, el('button', { type: 'button', class: 'ib', 'aria-label': 'Remove ' + c.name, title: 'Remove', onclick: () => removeConnection(c.name) }, icon('trash'))),
    el('div', { class: 'bar', 'aria-hidden': 'true' }))));
}
async function removeConnection(name) {
  if (!await ask('Remove the server “' + name + '”?', 'Its address and password are forgotten. Nothing on it is touched.', [['Remove', true, 'danger']])) return;
  try {
    state.info.connections = await api('DELETE', 'api/connections/' + encodeURIComponent(name));
    renderConnections();
    toast('Removed');
  } catch (err) { toast(err.message, true); }
}
function showConnForm(on) {
  $('conn-form').hidden = !on;
  $('conn-new').hidden = on;
  renderConnections();
  if (on) $('conn-name').focus(); else { $('conn-form').reset(); say($('conn-msg'), ''); }
}
$('conn-new').addEventListener('click', () => showConnForm(true));
$('conn-cancel').addEventListener('click', () => showConnForm(false));
$('conn-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const name = $('conn-name').value.trim();
  try {
    state.info.connections = await api('POST', 'api/connections', {
      name, url: $('conn-url').value.trim(), username: $('conn-user').value.trim(),
      password: $('conn-pass').value, insecure: $('conn-insecure').checked,
    });
    showConnForm(false);
    toast('“' + name + '” saved');
  } catch (err) { say($('conn-msg'), err.message, 'err'); }
});

const browse = { conn: null, path: '', entries: null, selected: new Set(), anchor: null, seq: 0 };

function openFolder([conn, ...dirs]) {
  const path = '/' + dirs.map((d) => d + '/').join('');
  $('conns').hidden = !!conn;
  $('browser').hidden = !conn;
  document.documentElement.classList.toggle('has-browser', !!conn);
  if (!conn) { browse.conn = null; renderConnections(); return; }
  if (browse.conn === conn && browse.path === path) return;
  Object.assign(browse, { conn, path, entries: null, anchor: null });
  browse.selected.clear();
  $('browse-filter').value = '';
  $('browse-find').classList.remove('open');
  const crumbs = [conn, ...dirs].map((d, i, all) => {
    const last = i === all.length - 1;
    return [i ? icon('next') : null, el('a', { href: address('remote', ...all.slice(0, i + 1)), 'aria-current': last && 'location', text: d })];
  });
  $('crumbs').hidden = !dirs.length;
  $('crumbs').replaceChildren(...[].concat(...crumbs).filter(Boolean));
  loadFolder();
}

async function loadFolder() {
  const { conn, path } = browse, seq = ++browse.seq;
  $('entries').replaceChildren();
  moreEntries.of(0);
  $('entries-empty').hidden = true;
  $('browse-dock').hidden = true;
  say($('browse-msg'), 'Opening…');
  try {
    const r = await api('GET', 'api/webdav/list?conn=' + encodeURIComponent(conn) + '&path=' + encodeURIComponent(path));
    if (seq !== browse.seq) return;
    browse.entries = r.entries;
    say($('browse-msg'), '');
    const y = scrolls.get(here.hash) || 0;
    renderFolder(y);
    window.scrollTo(0, y);
  } catch (err) { if (seq === browse.seq) say($('browse-msg'), err.message, 'err'); }
}

// Folders always come before files, whatever the order.
const ENTRY_ORDER = {
  name: () => 0,
  size: (a, b) => b.size - a.size,
  modified: (a, b) => (b.modified || 0) - (a.modified || 0),
};
function pickEntries() {
  const q = $('browse-filter').value.trim().toLowerCase(), by = ENTRY_ORDER[prefs.entries] || ENTRY_ORDER.name;
  return browse.entries.filter((e) => !q || e.name.toLowerCase().includes(q)).sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    return (prefs.entriesRev ? -1 : 1) * (by(a, b) || collator.compare(a.name, b.name));
  });
}

const moreEntries = growing('div', drawEntries);
$('entries').after(moreEntries.end);

function renderFolder(y = 0) {
  if (!browse.entries) return;
  browse.shown = pickEntries();
  browse.rows = new Map();
  $('entries').replaceChildren();
  moreEntries.reset(y);
  drawEntries();
  $('entries-empty').hidden = browse.shown.length > 0;
  $('entries-empty').textContent = browse.entries.length ? 'Nothing in this folder matches.' : 'This folder is empty.';
}
function drawEntries() {
  for (const e of browse.shown.slice(browse.rows.size, moreEntries.n)) {
    const box = el('input', { type: 'checkbox', 'aria-label': 'Select ' + e.name });
    box.addEventListener('click', () => selectEntry(e.path, box.checked));
    const type = e.dir ? 'folder' : typeOf(e.name) || 'file';
    // A folder opens; a file has nowhere to go, so it's ticked.
    const name = e.dir
      ? el('a', { class: 'name', href: address('remote', ...here.at, e.name), text: e.name })
      : el('span', { class: 'name', text: e.name, onclick: () => selectEntry(e.path, !browse.selected.has(e.path)) });
    const li = el('li', { class: e.dir ? 'row dir' : 'row' },
      el('label', { class: 'tile' }, box, icon(type, 'pic'), icon('check', 'tick')),
      name,
      el('span', { class: 'r-line', text: joined([!e.dir && e.size >= 0 && bytes(e.size), e.modified && new Date(e.modified * 1000).toLocaleDateString([], { dateStyle: 'medium' })]) }),
      el('div', { class: 'r-acts' }, isMedia(type) ? el('button', { type: 'button', class: 'ib', 'aria-label': 'Play ' + e.name, title: 'Play', onclick: () => openPlayer({ kind: 'webdav', conn: browse.conn, path: e.path }, e.name) }, icon('play')) : null),
      el('div', { class: 'bar', 'aria-hidden': 'true' }));
    $('entries').append(li);
    browse.rows.set(e.path, { li, box });
  }
  moreEntries.of(browse.shown.length);
  renderEntrySelection();
}

function selectEntry(path, on) {
  setRange(browse.shown.map((e) => e.path), browse.anchor, path, on, (k, v) => (v ? browse.selected.add(k) : browse.selected.delete(k)));
  browse.anchor = path;
  shiftHeld = false;
  renderEntrySelection();
}
function renderEntrySelection() {
  const chosen = browse.entries.filter((e) => browse.selected.has(e.path)), n = chosen.length;
  for (const [path, r] of browse.rows) {
    r.box.checked = browse.selected.has(path);
    r.li.classList.toggle('sel', r.box.checked);
  }
  const all = browse.shown.length > 0 && browse.shown.every((e) => browse.selected.has(e.path));
  $('browse-dock').hidden = !browse.entries.length;
  $('browse-all').checked = all;
  $('browse-all').indeterminate = n > 0 && !all;
  const size = chosen.reduce((sum, e) => sum + Math.max(0, e.dir ? 0 : e.size), 0);
  $('browse-count').textContent = n ? joined([n + ' selected', !chosen.some((e) => e.dir) && bytes(size)]) : 'Select all';
  $('browse-dl').textContent = n ? 'Download ' + count(n, 'item') : 'Download this folder';
}
$('browse-all').addEventListener('change', (e) => {
  for (const en of browse.shown) if (e.target.checked) browse.selected.add(en.path); else browse.selected.delete(en.path);
  renderEntrySelection();
});
$('browse-filter').addEventListener('input', () => renderFolder());
$('browse-sort').addEventListener('change', (e) => { setSort('entries', e.target.value); renderFolder(); });

$('browse-dl').addEventListener('click', async () => {
  const paths = browse.selected.size ? [...browse.selected] : [browse.path];
  $('browse-dl').disabled = true;
  try {
    const r = await api('POST', 'api/webdav/download', { conn: browse.conn, paths, output: $('browse-output').value.trim() });
    if (r.failed.length) toast(r.failed.length + ' didn’t start: ' + r.failed[0].error, true);
    if (r.started.length) toast(count(r.started.length, 'download') + ' started, into ' + r.output);
    browse.selected.clear();
    renderEntrySelection();
  } catch (err) { toast(err.message, true); }
  $('browse-dl').disabled = false;
});

// ---------- sharing a folder ----------

function applyShare(s) {
  const key = JSON.stringify(s || null);
  if (applyShare.last === key) return;
  applyShare.last = key;
  $('share-running').hidden = !s;
  $('share-form').hidden = !!s;
  if (!s) return;
  $('share-root').textContent = s.root;
  $('share-urls').replaceChildren(...s.urls.map((u) => {
    const [scheme, rest] = u.replace(/\/$/, '').split('//'), pic = icon('copy');
    const copy = el('button', { type: 'button', class: 'btn', title: 'Copy', 'aria-label': 'Copy ' + u, onclick: async () => {
      if (!await copyText(u)) return;
      toast('Address copied');
      setIcon(pic, 'check');
      setTimeout(() => setIcon(pic, 'copy'), 1800);
    } }, pic);
    // If it doesn't fit on one line, it's not to break inside the numbers.
    return el('li', {}, el('a', { href: u, target: '_blank', rel: 'noopener' }, scheme + '//', el('wbr'), rest), copy);
  }));
  $('share-note').textContent = [
    s.username ? 'Sign in as “' + s.username + '” with the password you chose.' : 'No password needed.',
    s.allow_write ? 'Files can be uploaded and deleted.' : 'Files can only be read.',
    s.tls ? 'Browsers warn about the certificate, because godl made it itself.' : '',
  ].filter(Boolean).join(' ');
}
document.querySelectorAll('[name=share-who]').forEach((r) => r.addEventListener('change', () => ($('share-login').hidden = !$('share-password').checked)));
$('share-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const login = $('share-password').checked;
  const missing = login && ['share-user', 'share-pass'].find((id) => !$(id).value.trim());
  if (missing) { say($('share-msg'), 'Choose a username and a password first.', 'err'); $(missing).focus(); return; }
  say($('share-msg'), '');
  try {
    applyShare(await api('POST', 'api/share', {
      dir: $('share-dir').value.trim(), port: +$('share-port').value || 8080,
      host: $('share-local').checked ? '127.0.0.1' : '0.0.0.0',
      username: login ? $('share-user').value.trim() : '', password: login ? $('share-pass').value : '',
      allow_write: $('share-write').checked, self_signed: $('share-tls').checked, insecure_no_auth: $('share-noauth').checked,
    }));
    $('share-pass').value = '';
    window.scrollTo(0, 0);
  } catch (err) { say($('share-msg'), err.message, 'err'); }
});
// What was wrong is being put right.
for (const f of ['conn', 'share']) $(f + '-form').addEventListener('input', () => say($(f + '-msg'), ''));
$('share-stop').addEventListener('click', async () => {
  try { await api('DELETE', 'api/share'); applyShare(null); toast('No longer shared'); } catch (err) { toast(err.message, true); }
});

// ---------- settings ----------

function fillSettings() {
  const s = state.info && state.info.settings;
  if (!s) return;
  $('s-max').value = s.max_concurrent;
  $('s-default-rate').value = s.default_rate_limit;
  $('s-global-rate').value = s.global_rate_limit;
  $('s-retry').checked = s.auto_retry;
  $('s-retry-max').value = s.auto_retry_max_attempts;
  $('s-notify').checked = s.notify_on_complete;
  $('s-tray').checked = s.show_tray;
  $('s-web').checked = s.webui;
  $('s-web-port').value = s.webui_port;
  $('s-web-net').checked = s.webui_network;
  $('s-web-user').value = s.webui_username;
  $('s-web-pass').value = '';
  $('s-web-pass-state').textContent = s.webui_password_set ? 'Empty keeps the one you have' : '';
  $('s-tb-key').value = '';
  $('s-tb-key-state').textContent = s.torbox_key_set ? 'Saved. Empty keeps it' : 'From torbox.app, Settings';
  $('s-tb-clear').checked = false;
  $('s-tb-default').checked = s.torbox_default;
  $('s-tb-keep').checked = s.torbox_keep;
  fillSettings.was = JSON.stringify(readSettings());
  settingsChanged();
}
function readSettings() {
  return {
    max_concurrent: +$('s-max').value || 0,
    default_rate_limit: $('s-default-rate').value.trim(),
    global_rate_limit: $('s-global-rate').value.trim(),
    auto_retry: $('s-retry').checked,
    auto_retry_max_attempts: +$('s-retry-max').value || 1,
    notify_on_complete: $('s-notify').checked,
    show_tray: $('s-tray').checked,
    webui: $('s-web').checked,
    webui_port: +$('s-web-port').value || 0,
    webui_network: $('s-web-net').checked,
    webui_username: $('s-web-user').value.trim(),
    webui_password: $('s-web-pass').value,
    torbox_api_key: $('s-tb-key').value.trim(),
    torbox_key_clear: $('s-tb-clear').checked,
    torbox_default: $('s-tb-default').checked,
    torbox_keep: $('s-tb-keep').checked,
  };
}
// Shows what matters given the rest, and the buttons once there's
// something to save.
function settingsChanged() {
  const key = state.info.settings.torbox_key_set;
  $('l-retry-max').hidden = !$('s-retry').checked;
  $('s-web-user').closest('.line').hidden = $('s-web-pass').closest('.line').hidden = !$('s-web-net').checked;
  $('s-tb-clear-wrap').hidden = !key;
  $('s-tb-default').closest('.switch').hidden = $('s-tb-keep').closest('.switch').hidden = !key && !$('s-tb-key').value;
  const changed = JSON.stringify(readSettings()) !== fillSettings.was;
  $('settings-dock').hidden = !changed;
  document.documentElement.classList.toggle('has-dock', changed);
  if (changed) say($('settings-msg'), 'Not saved yet');
}
$('settings-form').addEventListener('input', settingsChanged);
$('settings-undo').addEventListener('click', fillSettings);
$('settings-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const body = readSettings(), was = state.info.settings;
  const moved = !body.webui || body.webui_port !== was.webui_port || body.webui_network !== was.webui_network;
  say($('settings-msg'), body.torbox_api_key ? 'Checking the TorBox key…' : 'Saving…');
  try {
    state.info.settings = await api('PUT', 'api/settings', body);
    fillSettings();
    renderVia();
    if (!moved) { toast('Settings saved'); return; }
    if (state.info.android) { setTimeout(() => location.reload(), 1000); return; }
    // There's nothing at this address any more.
    leaveFeed();
    state.left = true;
    banner(body.webui ? 'Saved. This page has moved: run "godl web" in a terminal to open it again.' : 'The web interface is off. Running "godl web" in a terminal turns it on again.');
  } catch (err) { say($('settings-msg'), err.message, 'err'); }
});

// ---------- player ----------
//
// Plays in the page. Files the browser reads as they are go straight
// to it (seeking is the browser's own). Everything else arrives as a
// stream godl repackages on the fly, picture copied and never re-encoded,
// which can't be seeked inside, so a seek or a change of audio
// language restarts it at the new position. `offset` is where the
// current stream starts in the film; the video element's own clock
// counts from there.

const P = {
  req: null,         // what was asked for
  files: [], main: 0,   // what else there is to play: {n, name}; and which of it plays unasked
  id: null, info: null, plays: false, direct: false, offset: 0,
  audio: 0, subs: -1, cues: null, seeking: false,
};
const video = $('p-video');
let subTrack = null;

function playerWait(text) { $('p-wait').textContent = text || ''; $('p-wait').hidden = !text; }

function openPlayer(req, title, jobID) {
  P.req = req;
  P.files = [];
  $('p-title').textContent = title;
  showFiles();
  // It covers the page, so nothing there is to be reached meanwhile. What
  // just happened is still told.
  $('player').append($('toasts'));
  for (const n of document.body.children) n.inert = n !== $('player');
  $('player').hidden = false;
  document.body.style.overflow = 'hidden';
  $('player').focus({ preventScroll: true });
  openLayer(endPlayer);
  if (jobID) loadFiles(jobID);
  startSession();
}

function endPlayer() {
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  $('player').hidden = true;
  document.body.append($('toasts'));
  for (const n of document.body.children) n.inert = false;
  document.body.style.overflow = '';
  P.req = null;
  reset();
}

// Taking the address away drops the connection, which stops godl's ffmpeg.
function reset() {
  Object.assign(P, { id: null, info: null, plays: false, direct: false, offset: 0, audio: 0, subs: -1, cues: null, seeking: false });
  video.pause();
  video.removeAttribute('src');
  video.load();
  applyCues();
  showTime();
  playerWait('');
  $('player').className = 'player';
  $('p-fallback').hidden = $('p-ext').hidden = $('p-audio-wrap').hidden = $('p-subs-wrap').hidden = true;
}

// Where there's more than one to play, the name of the one playing is
// also where another is chosen.
async function loadFiles(jobID) {
  try {
    const { files } = await api('GET', 'api/jobs/' + encodeURIComponent(jobID) + '/files');
    if (files.length < 2 || !P.req || P.req.job !== jobID) return;
    const dir = commonFolder(files.map((f) => f.name));
    P.files = files.map((f) => ({ n: f.file, name: f.name.slice(dir.length) })).sort((a, b) => collator.compare(a.name, b.name));
    P.main = files.reduce((a, b) => (b.size > a.size ? b : a)).file;
    $('p-file').replaceChildren(...P.files.map((f) => el('option', { value: String(f.n), text: f.name })));
    showFiles();
  } catch { /* the main file still plays */ }
}
const thisFile = () => P.files.find((f) => f.n === (P.req.file || P.main));
function showFiles() {
  const many = P.files.length > 1;
  $('p-title').hidden = many;
  $('p-file').hidden = !many;
  if (many) $('p-file').value = String(thisFile().n);
}
function playFile(n) {
  P.req = Object.assign({}, P.req, { file: n });
  showFiles();
  startSession();
}
$('p-file').addEventListener('change', () => playFile(+$('p-file').value));

async function startSession() {
  const req = P.req;
  reset();
  playerWait(req.kind === 'link' ? 'Looking the video up…' : 'Opening…');
  let r;
  try {
    r = await api('POST', 'api/play/open', req);
  } catch (err) {
    if (P.req !== req) return;
    const signIn = req.kind === 'link' && !req.cookies && /sign in|not a bot|cookies/i.test(err.message);
    showFallback('It didn’t open', err.message + (signIn ? ' Go back and name the browser you’re signed in with (for example firefox), then try again.' : ''));
    return;
  }
  if (P.req !== req) return;
  r.audio = r.audio || [];
  r.subs = r.subs || [];
  Object.assign(P, { id: r.id, info: r, direct: r.direct });
  if (req.kind === 'link' && r.name) $('p-title').textContent = r.name;
  $('player').classList.toggle('music', !r.video);
  $('p-ext').hidden = false;
  $('p-audio').replaceChildren(...r.audio.map((t) => el('option', { value: String(t.index), text: trackLabel(t, 'Track') })));
  $('p-audio-wrap').hidden = r.audio.length < 2;
  $('p-subs').replaceChildren(el('option', { value: '-1', text: 'No subtitles' }), ...r.subs.map((t) => el('option', { value: String(t.index), disabled: !t.text, text: trackLabel(t, 'Subtitles') + (t.text ? '' : ' (not supported)') })));
  $('p-subs-wrap').hidden = r.subs.length === 0;
  showTime();

  const v = r.video;
  // Of a file as it is, the browser says itself if it can't.
  P.plays = !v || (v.mime ? video.canPlayType(v.mime) !== '' || !!(window.MediaSource && MediaSource.isTypeSupported(v.mime)) : r.direct);
  if (P.plays) load(0);
  else showFallback(browserName() + ' can’t show ' + v.codec.toUpperCase() + ' video', 'godl doesn’t convert video, but another app can play it as it is.', true);
}

function trackLabel(t, fallback) {
  const parts = [langName(t.language), t.title].filter(Boolean);
  const label = [...new Set(parts)].join(', ') || fallback + ' ' + (t.index + 1);
  return label + (t.codec && t.codec !== 'aac' && t.codec !== 'webvtt' ? ' · ' + t.codec.toUpperCase() : '');
}

async function load(t) {
  const id = P.id;
  if (P.direct) {
    P.offset = 0;
    video.src = 'api/play/' + id + '/file';
    if (t) video.currentTime = t;
  } else {
    playerWait('Loading…');
    let start = 0;
    if (t > 0) {
      try { start = (await api('GET', 'api/play/' + id + '/seek?t=' + t.toFixed(2))).start; } catch { start = t; }
    }
    if (P.id !== id) return;
    P.offset = start;
    video.src = 'api/play/' + id + '/stream?audio=' + P.audio + '&t=' + start.toFixed(3);
  }
  applyCues();
  video.play().catch(() => {});
}

// ---------- its controls ----------

const now = () => P.offset + (video.currentTime || 0);
const duration = () => (P.info && P.info.duration) || (isFinite(video.duration) ? video.duration : 0);

function showTime(t = now()) {
  const d = duration(), bar = $('p-seek');
  if (!P.seeking) bar.value = d ? String(Math.round((t / d) * 1000)) : '0';
  bar.disabled = !d;
  bar.style.setProperty('--at', bar.value / 10 + '%');
  bar.setAttribute('aria-valuetext', clock(t));
  $('p-cur').textContent = clock(t);
  $('p-dur').textContent = clock(d);
}
function showPlaying() {
  setIcon($('p-play').firstElementChild, video.paused ? 'play' : 'pause');
  $('p-play').setAttribute('aria-label', video.paused ? 'Play' : 'Pause');
  $('p-play').title = video.paused ? 'Play' : 'Pause';
  stir();
}
video.addEventListener('play', showPlaying);
video.addEventListener('pause', showPlaying);
video.addEventListener('playing', () => { playerWait(''); stir(); });
video.addEventListener('canplay', () => playerWait(''));
video.addEventListener('waiting', () => { if ($('p-fallback').hidden) playerWait('Loading…'); });
video.addEventListener('durationchange', () => showTime());
video.addEventListener('timeupdate', () => { if (!P.seeking) showTime(); });
video.addEventListener('error', async () => {
  const src = video.getAttribute('src');
  if (!src || $('player').hidden) return;
  P.plays = false;
  // The browser doesn't say why, but asking for it again may.
  let why = '';
  try {
    const stop = new AbortController(), resp = await fetch(src, { signal: stop.signal });
    if (!resp.ok) why = (await resp.json().catch(() => ({}))).error || resp.statusText;
    stop.abort();
  } catch (err) { why = err.message; }
  if (video.getAttribute('src') !== src) return;
  if (why) showFallback('It couldn’t be read', why, true);
  else showFallback(browserName() + ' couldn’t play it', 'Another app may know the format.', true);
});
const browserName = () => (state.info.android ? 'This app' : 'This browser');
// An album plays through.
video.addEventListener('ended', () => {
  const next = P.files[P.files.indexOf(thisFile()) + 1];
  if (P.info && !P.info.video && next) playFile(next.n);
});

const dragged = () => ($('p-seek').value / 1000) * duration();
$('p-seek').addEventListener('input', () => { P.seeking = true; showTime(dragged()); });
$('p-seek').addEventListener('change', () => { P.seeking = false; seekTo(dragged()); });

function seekTo(t) {
  if (!P.plays) return;
  const d = duration();
  t = Math.max(0, d ? Math.min(t, d - 0.5) : t);
  if (P.direct) { video.currentTime = t; return; }
  // Inside what's already arrived, the element can seek by itself.
  const rel = t - P.offset;
  const b = video.buffered;
  for (let i = 0; i < b.length; i++) {
    if (rel >= b.start(i) && rel <= b.end(i)) { video.currentTime = rel; return; }
  }
  load(t);
}
const skip = (s) => seekTo(now() + s);
$('p-rew').addEventListener('click', () => skip(-10));
$('p-fwd').addEventListener('click', () => skip(10));

function playPause() {
  if (!P.plays) return;
  if (video.ended) seekTo(0);
  if (video.paused) video.play().catch(() => {}); else video.pause();
}
$('p-play').addEventListener('click', playPause);
$('p-audio').addEventListener('change', (e) => { P.audio = +e.target.value; load(now()); });

function showVolume() {
  const v = video.muted ? 0 : video.volume;
  setIcon($('p-mute').firstElementChild, v ? 'volume' : 'muted');
  $('p-mute').setAttribute('aria-pressed', String(!v));
  $('p-volume').value = String(v);
  $('p-volume').style.setProperty('--at', v * 100 + '%');
}
function setVolume(v) {
  video.muted = false;
  prefs.volume = video.volume = Math.min(1, Math.max(0, v));
  savePrefs();
}
video.addEventListener('volumechange', showVolume);
$('p-volume').addEventListener('input', (e) => setVolume(+e.target.value));
$('p-mute').addEventListener('click', () => (video.muted = !video.muted));
video.volume = prefs.volume === undefined ? 1 : prefs.volume;
showVolume();

function fullScreen() {
  const all = $('player');
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  else if (all.requestFullscreen) all.requestFullscreen().catch(() => {});
  else if (video.webkitEnterFullscreen) video.webkitEnterFullscreen();   // an iPhone has its own player for that
}
$('p-full').addEventListener('click', fullScreen);
$('p-close').addEventListener('click', closeLayer);

// The controls lie over the picture, and go once nothing has moved for a
// few seconds. A click plays and pauses; a finger only brings them back or
// sends them away.
let quietTimer = 0, finger = false, byKey = false;
function stir() {
  clearTimeout(quietTimer);
  $('player').classList.remove('quiet');
  quietTimer = setTimeout(hush, document.activeElement.tagName === 'SELECT' ? 10000 : 3000);
}
function hush() {
  if (video.paused || !P.info || !P.info.video || !$('p-fallback').hidden || !$('p-wait').hidden) return;
  if (!finger && $('player').querySelector('.p-head:hover, .p-controls:hover')) stir();
  else $('player').classList.add('quiet');
}
$('player').addEventListener('pointermove', (e) => { if (e.pointerType === 'mouse') { finger = false; stir(); } });
$('player').addEventListener('pointerdown', (e) => {
  finger = e.pointerType !== 'mouse';
  byKey = false;
  if (!finger || !$('p-stage').contains(e.target)) stir();
});
$('p-stage').addEventListener('click', () => {
  if (!finger) playPause();
  else if ($('player').classList.contains('quiet') || !P.info || !P.info.video) stir();
  else $('player').classList.add('quiet');
});
$('p-stage').addEventListener('dblclick', () => { if (!finger) fullScreen(); });
// Once something was clicked, the space bar is for pausing again.
const letGo = (e) => { if (!byKey && e.target.closest('.p-controls, #p-file')) $('player').focus({ preventScroll: true }); };
$('player').addEventListener('click', (e) => { if (e.target.closest('button')) letGo(e); });
$('player').addEventListener('change', letGo);

document.addEventListener('keydown', (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey || $('ask').open) return;
  const field = inField(e.target);
  if (!$('player').hidden) {
    byKey = true;
    stir();
    if (e.key === 'Escape') closeLayer();
    if (field || !$('p-fallback').hidden) return;
    const at = video.muted ? 0 : video.volume;
    const does = {
      k: playPause, f: fullScreen, m: () => $('p-mute').click(),
      ArrowRight: () => skip(10), ArrowLeft: () => skip(-10),
      ArrowUp: () => setVolume(at + 0.1), ArrowDown: () => setVolume(at - 0.1),
    }[e.key] || (e.key === ' ' && e.target.tagName !== 'BUTTON' ? playPause : null);
    if (does) { e.preventDefault(); does(); }
    return;
  }
  if (e.key === 'Escape') {
    if (field) e.target.blur();
    else if (state.selecting) closeLayer();
    else if (!$('back').hidden || D.id) goUp();
  } else if (e.key === '/' && !field) {
    const box = [$('job-filter'), $('browse-filter')].find((b) => !b.closest('.tools').hidden);
    if (box) { e.preventDefault(); box.focus(); }
  }
});

// ---------- its subtitles ----------
//
// Fetched once per track, timed against the whole film, and shifted onto
// the current stream's clock after every restart. They're drawn here
// rather than by the browser, which would put them under the controls.

$('p-subs').addEventListener('change', async (e) => {
  const id = P.id;
  P.subs = +e.target.value;
  P.cues = null;
  if (P.subs >= 0) {
    try {
      const resp = await fetch('api/play/' + id + '/subs?track=' + P.subs);
      if (!resp.ok) throw new Error((await resp.json().catch(() => ({}))).error || resp.statusText);
      const cues = parseVTT(await resp.text());
      if (P.id !== id) return;
      P.cues = cues;
    } catch (err) { toast('Subtitles: ' + err.message, true); P.subs = -1; e.target.value = '-1'; }
  }
  applyCues();
});

function parseVTT(text) {
  const ts = (s) => {
    const p = s.trim().split(':').map(parseFloat);
    return p.length === 3 ? p[0] * 3600 + p[1] * 60 + p[2] : p[0] * 60 + p[1];
  };
  const cues = [];
  for (const block of text.replace(/\r/g, '').split(/\n\n+/)) {
    const ls = block.split('\n');
    const i = ls.findIndex((l) => l.includes('-->'));
    if (i < 0) continue;
    const [a, b] = ls[i].split('-->');
    const text = ls.slice(i + 1).join('\n').trim();
    if (text) cues.push({ start: ts(a), end: ts(b.trim().split(/\s+/)[0]), text });
  }
  return cues;
}

function applyCues() {
  if (!subTrack) {
    if (!P.cues) return;
    subTrack = video.addTextTrack('subtitles', 'Subtitles');
    subTrack.addEventListener('cuechange', showCues);
  }
  subTrack.mode = 'hidden';   // timed, but not drawn; its cues are out of reach otherwise
  for (const c of [...(subTrack.cues || [])]) subTrack.removeCue(c);
  for (const c of P.cues || []) {
    if (c.end > P.offset) subTrack.addCue(new VTTCue(Math.max(0, c.start - P.offset), c.end - P.offset, c.text));
  }
  if (!P.cues) subTrack.mode = 'disabled';
  showCues();
}
function showCues() {
  $('p-cues').replaceChildren(...[...(subTrack.activeCues || [])].map((c) => el('p', {}, el('span', {}, c.getCueAsHTML()))));
}
// An iPhone's own player shows them only if they're the browser's to draw.
video.addEventListener('webkitbeginfullscreen', () => { if (P.cues) subTrack.mode = 'showing'; });
video.addEventListener('webkitendfullscreen', () => { if (P.cues) subTrack.mode = 'hidden'; });

// They stay at the foot of the picture, which may end well above that of
// the screen.
function placeCues() {
  const { clientWidth: w, clientHeight: h } = $('p-stage');
  const tall = video.videoWidth ? (w * video.videoHeight) / video.videoWidth : h;
  $('p-cues').style.setProperty('--under', Math.max(0, (h - tall) / 2) + 'px');
}
video.addEventListener('resize', placeCues);
if (window.ResizeObserver) new ResizeObserver(placeCues).observe($('p-stage'));

// ---------- playing it elsewhere ----------

$('p-ext').addEventListener('click', () => {
  if (!$('p-fallback').hidden) return;
  openLayer(() => {
    // It may have stopped playing here since.
    if (P.plays) { $('p-fallback').hidden = true; $('player').classList.remove('aside'); stir(); }
  });
  showFallback('Play it in another app', '', true);
});

// Takes the place of the picture: why there's none, if there isn't, and
// what else can be done if it did open.
async function showFallback(title, why, links) {
  const id = P.id, android = state.info.android;
  video.pause();
  playerWait('');
  $('p-reason').textContent = title;
  $('p-why').textContent = why;
  $('p-links').replaceChildren();
  $('p-fallback').hidden = false;
  $('player').classList.add('aside');
  $('player').classList.remove('quiet');
  if (!links) return;
  let r;
  try {
    r = await api('POST', 'api/play/' + id + '/link');
  } catch (err) {
    if (P.id === id) $('p-links').replaceChildren(el('p', { text: err.message }));
    return;
  }
  if (P.id !== id) return;
  const url = location.origin + r.stream;
  const field = el('input', { type: 'text', readonly: true, value: url, 'aria-label': 'Address for other apps' });
  const copy = button('Copy', 'copy', async () => {
    if (await copyText(url)) copy.lastChild.textContent = 'Copied';
    else { field.focus(); field.setSelectionRange(0, url.length); copy.lastChild.textContent = 'Press Copy'; }
    setTimeout(() => (copy.lastChild.textContent = 'Copy'), 1800);
  });
  // On a phone it goes straight to an app. VLC's link does nothing if VLC
  // isn't installed, so it's offered beside the address, never instead.
  const first = android ? button('Choose an app', 'open', () => openFile(url), 'primary')
    : isPhone() ? el('a', { class: 'btn primary', href: 'vlc://' + url }, icon('open'), 'Open in VLC') : null;
  const rest = [
    !r.download ? button('Download it with godl', 'godl', saveLink)
      : !android ? el('a', { class: 'btn', href: r.download, download: '' }, icon('godl'), 'Download to this device') : null,
    P.plays ? button('Back to the video', '', closeLayer) : null,
  ].filter(Boolean);
  $('p-links').replaceChildren(...[
    first && el('div', { class: 'acts' }, first),
    el('p', { text: 'This address plays it in any app that opens one. In VLC, that’s Open Network Stream.' }),
    el('div', { class: 'p-link' }, field, copy),
    el('p', { class: 'hint', text: (r.remote ? 'It has every audio language, and works' : 'It works') + ' for 12 hours, on any device that can reach this page.' }),
    rest.length && el('div', { class: 'acts' }, ...rest),
  ].filter(Boolean));
}

const isPhone = () => /iPhone|iPad|iPod|Android/i.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

// Puts text on the clipboard. The Clipboard API only exists on
// https or localhost, so a phone using the page over the home network
// (plain http) needs the older route: a selected, editable element and
// execCommand('copy'), which Safari on iOS accepts during a tap only
// when the selection is a real range on an editable node.
async function copyText(text) {
  if (navigator.clipboard && window.isSecureContext) {
    try { await navigator.clipboard.writeText(text); return true; } catch { /* fall through */ }
  }
  const ta = document.createElement('textarea');
  ta.value = text;
  ta.style.position = 'fixed';
  ta.style.top = '0';
  ta.style.left = '0';
  ta.style.opacity = '0';
  ta.style.fontSize = '16px'; // anything smaller makes iOS zoom the page
  ta.contentEditable = 'true';
  document.body.append(ta);
  const range = document.createRange();
  range.selectNodeContents(ta);
  const sel = window.getSelection();
  sel.removeAllRanges();
  sel.addRange(range);
  ta.setSelectionRange(0, text.length);
  let ok = false;
  try { ok = document.execCommand('copy'); } catch { ok = false; }
  sel.removeAllRanges();
  ta.remove();
  return ok;
}

async function saveLink() {
  try {
    const r = await api('POST', 'api/jobs', { type: 'social', links: [P.req.link] });
    if (r.failed.length) throw new Error(r.failed[0].error);
    toast('Download started');
  } catch (err) { toast(err.message, true); }
}

// ---------- start ----------

async function init() {
  try {
    state.info = await api('GET', 'api/state');
  } catch (err) { if ($('banner').hidden) banner(err.message); return; }
  const { version, android, downloads, presets, share } = state.info;
  document.documentElement.classList.toggle('app', !!android);
  const where = android ? 'this phone' : 'the computer godl runs on';
  document.querySelectorAll('.where').forEach((n) => (n.textContent = where));
  $('version').textContent = version;
  if (/^Mac/.test(navigator.platform)) $('paste-key').textContent = '⌘V';
  $('new-preset').replaceChildren(...presets.map((p) => el('option', { value: p.name, text: p.name + ' – ' + p.description })));
  for (const id of ['new-output', 'browse-output', 'share-dir']) $(id).placeholder = downloads;
  $('paste').hidden = !(navigator.clipboard && navigator.clipboard.readText && window.isSecureContext) || android;
  $('watch-cookies').value = prefs.watchCookies || '';
  applyShare(share);
  showSort();
  setKind('url');
  show();
  connectFeed();
}
init();
