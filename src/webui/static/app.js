// godl's web interface. Plain script, no framework and no build step:
// everything it does goes through the daemon's /api routes, and live
// updates arrive over one Server-Sent Events feed.
'use strict';

const $ = (id) => document.getElementById(id);
const page = document.body;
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
const svgEl = (tag, props = {}, ...kids) => {
  const e = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(props)) e.setAttribute(k, v);
  e.append(...kids);
  return e;
};

// Phones that no longer get updates have a web view from 2020.
if (!Element.prototype.replaceChildren) {
  Element.prototype.replaceChildren = DocumentFragment.prototype.replaceChildren = function (...nodes) {
    this.textContent = '';
    this.append(...nodes);
  };
}

// A pictogram from the sheet at the top of the page. Its shape is copied:
// drawn by way of <use>, it loses its colour in some phones' web views, and
// a long list takes longer.
function setIcon(svg, name) {
  const from = $('i-' + name).cloneNode(true);
  svg.setAttribute('viewBox', from.getAttribute('viewBox'));
  svg.replaceChildren(...from.childNodes);
}
function icon(name) {
  const svg = svgEl('svg', { class: 'i', 'aria-hidden': 'true' });
  setIcon(svg, name);
  return svg;
}
document.querySelectorAll('.i > use').forEach((u) => setIcon(u.parentNode, u.getAttribute('href').slice(3)));

// The apps have the same page. They do for it what a browser can't, and iOS
// leaves some things out: no other program can be started there, so there's
// no yt-dlp and no ffmpeg, and an app that's been left is soon stopped.
const inApp = () => !!(state.info && (state.info.android || state.info.ios));
const onIphone = () => !!(state.info && state.info.ios);
// What godl runs on.
const thisThing = () => (!inApp() ? 'computer' : !onIphone() ? 'phone' : Math.min(screen.width, screen.height) < 600 ? 'iPhone' : 'iPad');
const NO_VIDEOS = 'The iPhone app can’t download from video sites yet.';

const button = (label, name, onclick, cls = 'chip') => el('button', { type: 'button', class: cls, onclick }, name ? icon(name) : null, label);
const round = (label, name, onclick, cls = '') => el('button', { type: 'button', class: 'rb ' + cls, 'aria-label': label, title: label, onclick }, icon(name));

// The coloured tile that says what kind of thing something is.
const KIND_ICON = { film: 'film', note: 'note', picture: 'picture', doc: 'doc', zip: 'zip', disc: 'disc', app: 'app', torrent: 'torrent', folder: 'folder', file: 'file', server: 'server' };
function setTile(tile, what) {
  tile.dataset.k = what;
  setIcon(tile.firstChild, KIND_ICON[what]);
}
const tile = (what) => el('span', { class: 't', 'data-k': what, 'aria-hidden': 'true' }, icon(KIND_ICON[what]));
const tick = () => el('span', { class: 'tick', 'aria-hidden': 'true' }, icon('check'));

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
//
// Sizes and times are written as the terminal, the tray and the phone's
// messages write them: see src/format.rs and src/summary.rs.

function sized(n) {
  if (!(n >= 1024)) return [String(Math.max(0, Math.floor(n || 0))), 'B'];
  const u = ['KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let i = 0;
  for (n /= 1024; n >= 1024 && i < u.length - 1; n /= 1024) i++;
  return [n.toFixed(n < 99.95 ? 1 : 0), u[i]];
}
const bytes = (n) => sized(n).join('\u00a0');   // never apart at the end of a line
const rate = (n) => bytes(n) + '/s';
const count = (n, one, many) => n + ' ' + (n === 1 ? one : many || one + 's');
const joined = (parts) => parts.filter(Boolean).join(' · ');

function left(s) {
  const m = Math.floor((s + 30) / 60);
  if (s < 100) return Math.max(1, Math.round(s)) + ' s left';
  if (m < 100) return m + ' min left';
  if (m >= 2880) return Math.floor(m / 1440) + ' days left';
  return Math.floor(m / 60) + ' h ' + (m % 60 ? (m % 60) + ' min ' : '') + 'left';
}
function ago(t) {
  const now = new Date(), then = new Date(t * 1000), s = (now - then) / 1000;
  const days = Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(then).setHours(0, 0, 0, 0)) / 864e5);
  if (s < 90) return 'just now';
  if (s < 3570) return Math.round(s / 60) + ' min ago';
  if (!days || s < 6 * 3600) return Math.round(s / 3600) + ' h ago';
  if (days < 7) return days === 1 ? 'yesterday' : days + ' days ago';
  return then.toLocaleDateString([], { day: 'numeric', month: 'short', year: then.getFullYear() === now.getFullYear() ? undefined : 'numeric' });
}
function clock(s) {
  if (!(s >= 0) || !isFinite(s)) return '0:00';
  s = Math.floor(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  const mm = h ? String(m).padStart(2, '0') : String(m);
  return (h ? h + ':' : '') + mm + ':' + String(sec).padStart(2, '0');
}
const percent = (done, total) => Math.min(100, Math.floor((done / total) * 100)) + '%';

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
  film: 'mkv mp4 m4v webm avi mov ts m2ts mpg mpeg wmv flv 3gp ogv vob divx xvid asf f4v m1v m2v mpe m2p m2t mts tp trp evo mk3d mxf rm rmvb ogm qt dv 3g2 3gpp wtv amv',
  note: 'mp3 flac m4a m4b ogg opus oga wav aac wma aiff ape aif aifc mka weba m4r mp2 mpa ac3 eac3 ec3 dts dtshd thd mlp amr awb caf au w64 wv tta tak shn mpc spx dsf dff ra',
  picture: 'jpg jpeg png gif webp avif heic bmp tif tiff svg raw dng cr2 nef psd',
  zip: 'zip tar gz tgz bz2 xz txz zst 7z rar lz lz4 cab',
  disc: 'iso img dmg vhd vhdx vmdk qcow2 wim',
  app: 'exe msi deb rpm apk appimage flatpak snap pkg jar msix xapk',
  doc: 'pdf epub mobi azw3 txt md doc docx odt rtf xls xlsx ods csv ppt pptx odp html json xml srt vtt',
}).reduce((map, [type, exts]) => { exts.split(' ').forEach((x) => map.set(x, type)); return map; }, new Map());
const typeOf = (name) => { const m = /\.([a-z0-9]{1,8})$/i.exec(name); return (m && TYPES.get(m[1].toLowerCase())) || ''; };
const isMedia = (type) => type === 'film' || type === 'note';
const KIND_WORD = { film: 'Video', note: 'Sound', picture: 'Picture', doc: 'Document', zip: 'Archive', disc: 'Disc image', app: 'App', torrent: 'Torrent', folder: 'Folder', file: 'File' };

// What this browser remembers between visits, or not if it doesn't want to.
const prefs = (() => { try { return JSON.parse(localStorage.getItem('godl') || '{}'); } catch { return {}; } })();
function savePrefs() { try { localStorage.setItem('godl', JSON.stringify(prefs)); } catch { /* not kept */ } }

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
    throw new Error('Can’t reach godl. Is it still running?');
  }
  if (resp.status === 401) {
    banner('This page has to sign in again. ' + (onIphone() ? 'Close godl and open it once more.' : 'Run “godl web” in a terminal to open it afresh.'));
    throw new Error('Not signed in.');
  }
  const data = await resp.json().catch(() => ({}));
  if (!resp.ok) throw Object.assign(new Error(data.error || resp.statusText), { status: resp.status });
  return data;
}

// What's wrong with the page as a whole; stays until it's put right.
function banner(text) {
  if ($('banner').textContent === text) return;
  $('banner').textContent = text;
  $('banner').hidden = !text;
}

// What became of something just done. Goes by itself.
function toast(text, bad) {
  const t = el('div', { class: bad ? 'gl toast err' : 'gl toast' }, icon(bad ? 'alert' : 'check'), el('span', { text }));
  t.at = Date.now();
  t.addEventListener('click', () => t.remove());
  $('toasts').append(t);
  while ($('toasts').children.length > 3) $('toasts').firstChild.remove();
  setTimeout(() => t.remove(), bad ? 9000 : 4000);
}
const sorry = (err) => toast(err.message, true);
// An error of godl's as a sentence of its own.
const sentence = ({ message: m }) => m.charAt(0).toUpperCase() + m.slice(1).replace(/\.?$/, '.');

function say(node, text, how) {
  node.textContent = text || '';
  node.classList.toggle('err', how === 'err');
  node.classList.toggle('ok', how === 'ok');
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
  removed: new Set(), // ids this page has taken off the list
  left: false,        // whether godl stopped serving this page
};

// ---------- going back ----------
//
// Sections, opened downloads and folders are addresses, so Back works on
// them by itself. What only covers the page takes a step in its history
// too: on a phone, Back is how such things are closed.

const layers = [];
let leaving = null;   // what to do once the step back has been taken
function openLayer(close) {
  layers.push(close);
  history.pushState({ layer: layers.length, step: ++stepped, at: trail.length - 1, from: trail[trail.length - 2] }, '');
}
// Answers once it's closed and the history is where it was, so that what
// comes next may take a step of its own.
const closeLayer = () => closeLayers(1);
function closeLayers(n) {
  if (!layers.length || n < 1) return Promise.resolve();
  if (!leaving) {
    leaving = {};
    leaving.over = new Promise((done) => (leaving.done = done));
    history.go(-n);
  }
  return leaving.over;
}
window.addEventListener('popstate', (e) => {
  const { layer: stay = 0, step: to } = e.state || {}, back = to < stepped;
  if (to !== undefined) stepped = to;
  // The step of something long closed, left behind when a link was followed
  // from under it: nothing would happen there, so it's passed over.
  if (stay > layers.length) { if (back) history.back(); else history.forward(); return; }
  while (layers.length > stay) layers.pop()();
  const { done } = leaving || {};
  leaving = null;
  if (done) done();
});

// Asks before what can't be undone, or for something that's needed.
// Answers with the value of the button chosen, or with nothing.
function ask(title, text, choices, more) {
  const d = $('ask');
  $('ask-title').textContent = title;
  $('ask-text').textContent = text;
  $('ask-more').replaceChildren(...(more || []));
  return new Promise((done) => {
    let answer;
    const by = document.activeElement, under = layers.length;
    // With what it has opened since.
    const close = (v) => { answer = v; closeLayers(layers.length - under); };
    $('ask-acts').replaceChildren(
      ...choices.map(([label, value, cls]) => button(label, '', () => close(value), cls || 'chip')),
      button('Cancel', '', () => close(), 'quiet'));
    d.onclick = (e) => { if (e.target === d) close(); };
    d.oncancel = (e) => { e.preventDefault(); close(); };
    ask.close = close;
    openLayer(() => {
      if (d.close) d.close(); else d.removeAttribute('open');
      if (by && by.isConnected) by.focus({ preventScroll: true });
      done(answer);
    });
    if (d.showModal) d.showModal(); else d.setAttribute('open', '');
  });
}
const asking = () => $('ask').hasAttribute('open');

// A menu beside the button that opens it. Its items are
//   {text, icon, note, on, bad, do}   something to do or, with `on`, to choose
//   {text, note, more}                more() has the items to show instead
//   'Text'                            what the ones below it are
//   null                              a line between two groups
// `now` is for what a browser only allows during the tap itself.
let menuBy = null;
function openMenu(by, items) {
  const m = $('menu');
  menuBy = by;
  fillMenu(items);
  $('shade').hidden = m.hidden = false;
  by.setAttribute('aria-expanded', 'true');
  openLayer(() => {
    $('shade').hidden = m.hidden = true;
    by.removeAttribute('aria-expanded');
    if (by.isConnected) by.focus({ preventScroll: true });
  });
  placeMenu();
}
function fillMenu(items) {
  $('menu').replaceChildren(...items.map((it) => {
    if (!it) return el('hr');
    if (typeof it === 'string') return el('p', { text: it });
    const choice = it.on !== undefined;
    return el('button', {
      type: 'button', role: choice ? 'menuitemradio' : 'menuitem', 'aria-checked': choice ? String(it.on) : null, class: it.bad ? 'bad' : '',
      onclick: () => {
        if (it.more) { fillMenu(it.more()); placeMenu(); return; }
        if (it.now) it.do();
        closeLayer().then(() => it.now || it.do());
      },
    }, it.icon ? icon(it.icon) : null, el('span', { text: it.text }), it.note ? el('small', { text: it.note }) : null,
    it.on ? icon('check') : it.more ? icon('next') : null);
  }));
}
function placeMenu() {
  const m = $('menu'), at = menuBy.getBoundingClientRect(), w = page.clientWidth, h = window.innerHeight;
  const y = Math.min(at.bottom + 8, h - m.offsetHeight - 12);
  m.style.right = Math.max(12, w - at.right) + 'px';
  m.style.top = Math.max(12, y) + 'px';
  const first = m.querySelector('[aria-checked=true]') || m.querySelector('button');
  first.focus({ preventScroll: true });
}
$('shade').addEventListener('click', closeLayer);
window.addEventListener('resize', () => { if (!$('menu').hidden) closeLayer(); });
$('menu').addEventListener('keydown', (e) => {
  const all = [...$('menu').querySelectorAll('button')], i = all.indexOf(document.activeElement);
  const to = { ArrowDown: i + 1, ArrowUp: i - 1 + all.length, Home: 0, End: all.length - 1 }[e.key];
  if (to !== undefined) { e.preventDefault(); all[to % all.length].focus(); }
  if (e.key === 'Tab') { e.preventDefault(); closeLayer(); }
});

// ---------- where the page is ----------

const VIEWS = { downloads: 'Downloads', new: 'Add a download', watch: 'Watch', devices: 'Devices', remote: 'Servers', share: 'Share', settings: 'Settings' };
// These are opened from another one, and lead back there.
const PARENT = { remote: 'devices', share: 'devices' };
// These have further pages. '#watch/channels/x' is the page 'channels' of
// "watch": it's all in the element 'watch-channels', and is opened with
// ['x']. '' is the first, 'watch-home'. A page is {title, tools, open, close, up},
// all of them optional: a title or a function of what it's opened with, a
// function that makes the buttons in the header, and what to do when it's
// come to and left. open is called again when what it's opened with changes.
// `up` is where the arrow in the header leads if not to the page before its
// own. With `anywhere`, it's opened from several places, and the arrow goes
// back to whichever it was. Without what's opened there's none to show of
// some: `bare` is the page that comes instead.
const PAGES = { watch: {}, devices: {}, settings: {} };
const addPage = (view, name, how) => (PAGES[view][name] = how);
// Wide enough to open a download beside the list, as in app.css.
const beside = window.matchMedia('(min-width: 1240px)');

let here = { view: '', at: [], hash: '' };
const trail = [];            // the addresses back to the first
let stepped = 0;             // how many entries into the history that is
const scrolls = new Map();   // how far down each was left
let replacing = false;
if ('scrollRestoration' in history) history.scrollRestoration = 'manual';

const address = (...parts) => '#' + parts.map(encodeURIComponent).join('/');
function route() {
  const [said, ...at] = location.hash.slice(1).split('/').filter(Boolean).map((s) => {
    try { return decodeURIComponent(s); } catch { return s; }
  });
  // Only names of ours: '#constructor' is something every object has.
  const view = Object.keys(VIEWS).find((v) => v === said);
  if (!view) return { view: 'downloads', at: [], hash: '#downloads' };
  if (!Object.keys(PAGES).includes(view)) return { view, at, hash: location.hash };
  const name = Object.keys(PAGES[view]).find((n) => n && n === at[0]) || '', { bare } = PAGES[view][name] || {};
  if (bare !== undefined && at.length < 2) return { view, at: bare ? [bare] : [], hash: bare ? address(view, bare) : '#' + view, name: bare, own: PAGES[view][bare] };
  return { view, at: name ? at : [], hash: name ? location.hash : '#' + view, name, own: PAGES[view][name] || {} };
}
function go(hash, replace) {
  if (hash === here.hash) return;
  replacing = !!replace;
  if (replace) location.replace(hash); else location.hash = hash;
}
// Up from a folder or an opened download, by way of Back if that leads there.
function goUp(up = address(here.view, ...here.at.slice(0, -1))) {
  if (trail[trail.length - 2] === up) history.back(); else go(up, true);
}
// What the arrow in the header does.
function goOut() {
  const own = here.own || {};
  if (own.anywhere && trail.length > 1) history.back();
  else goUp(own.up || address(PARENT[here.view] || here.view, ...(here.name ? here.at.slice(0, -1) : [])));
}
// Out of the form for a new download, to where it was opened from.
function goBack() {
  if (trail.length > 1) history.back(); else go('#downloads', true);
}

function show() {
  const from = here;
  here = route();
  // One that was here before says which it was. A new one is told.
  const was = history.state || {};
  if (was.at === undefined) {
    if (replacing && trail.length) trail.pop(); else if (trail.length) stepped++;
    history.replaceState({ step: stepped, at: trail.length, from: trail[trail.length - 1] }, '');
    trail.push(here.hash);
  } else {
    stepped = was.step;
    trail.length = was.at;
    if (was.at) trail[was.at - 1] = was.from;
    trail.push(here.hash);
  }
  replacing = false;

  const { view, at } = here;
  page.dataset.view = view;
  for (const v of Object.keys(VIEWS)) $('view-' + v).hidden = v !== view;
  // What was said on the last screen would only be in the way on this one,
  // except for what led here.
  if (view !== from.view) for (const t of [...$('toasts').children]) if (Date.now() - t.at > 600) t.remove();
  document.querySelectorAll('.nav a[data-view]').forEach((a) => {
    if (a.dataset.view === (PARENT[view] || view)) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  });
  // Opening a download beside the list leaves the list where it is.
  const still = beside.matches && view === 'downloads' && from.view === 'downloads';
  if (!still) scrolls.set(from.hash, from.view === 'downloads' && from.at.length ? 0 : window.scrollY);

  if (from.own && from.own.close && (from.view !== view || from.name !== here.name)) from.own.close();
  if (here.own) {
    for (const name of ['', ...Object.keys(PAGES[view])]) { const n = $(view + '-' + (name || 'home')); if (n) n.hidden = name !== here.name; }
    if (here.own.open) here.own.open(at.slice(1));
  }
  openDetail(view === 'downloads' ? at[0] || null : null);
  if (view === 'remote') openFolder(at);
  if (view === 'settings' && from.view !== view) fillSettings();
  if (view === 'devices') renderDevices();
  if (view === 'share' && from.view !== view) openShare();
  if (view === 'new' && from.view !== view) openNew();
  settle(view !== from.view || here.name !== from.name);
  renderHead();
  if (!still) window.scrollTo(0, scrolls.get(here.hash) || 0);
  pageComes(from);
}
// Until the page knows what there is, it's shown by init().
window.addEventListener('hashchange', () => { if (state.info) show(); });
window.addEventListener('scroll', () => page.classList.toggle('scrolled', window.scrollY > 6), { passive: true });
beside.addListener(() => { settle(true); renderHead(); });

// How high the water stands depends on what there is to show. On its own,
// that never changes while someone's looking at the list, or it would jump
// away under their finger when the last download is done.
function settle(moved) {
  const { view, at } = here, none = state.loaded && !state.jobs.size;
  const busy = [...state.jobs.values()].some((j) => !over(j) && (j.status !== 'failed'));
  if (moved || busy || none) page.classList.toggle('calm', !busy);
  page.classList.toggle('fresh-start', view === 'downloads' && none);
  page.classList.toggle('alone', view === 'downloads' && at.length > 0 && !beside.matches);
  page.classList.toggle('beside', view === 'downloads' && at.length > 0 && beside.matches);
  $('start').hidden = !none;
  $('list').hidden = !state.loaded || none;
  if (state.loaded && page.classList.contains('loading')) requestAnimationFrame(() => page.classList.remove('loading'));
}

function titleNow() {
  const title = here.own && here.own.title;
  return (typeof title === 'function' ? title(here.at.slice(1)) : title) || VIEWS[here.view];
}
$('h-back').addEventListener('click', () => goOut());

function renderHead() {
  const { view, at } = here;
  const own = here.own || {};
  $('title').textContent = titleNow();
  $('h-back').hidden = !PARENT[view] && !here.name;
  const tools = own.tools ? own.tools(at.slice(1)) : [];
  $('own-tools').hidden = !tools.length;
  $('own-tools').replaceChildren(...tools);
  $('job-tools').hidden = view !== 'downloads';
  $('browse-tools').hidden = view !== 'remote';
  $('browse-find').hidden = $('browse-more').hidden = !at.length;
  $('share-tools').hidden = view !== 'share' || !state.share;
  renderSearch();
  renderTitle();
}
// What the browser's tab says: how far it all is, while something's coming.
function renderTitle() {
  let done = 0, total = 0;
  for (const j of state.jobs.values()) {
    if (j.status === 'active' && j.total > 0 && !j.torbox_only) { done += Math.min(j.done, j.total); total += j.total; }
  }
  const how = total ? percent(done, total) + ' · ' : '';
  const text = how + (here.view === 'downloads' ? 'godl' : titleNow() + ' – godl');
  if (document.title !== text) document.title = text;
}

// The section already on show goes back to its top.
document.querySelectorAll('.nav a').forEach((a) => a.addEventListener('click', () => {
  if (a.getAttribute('href') === here.hash) window.scrollTo(0, 0);
}));

// Where there's no room for a search box it opens over the header.
const searches = [$('job-find'), $('browse-find')];
function renderSearch() {
  for (const box of searches) {
    const input = box.querySelector('input');
    box.classList.toggle('filled', !!input.value);
    box.classList.toggle('open', !!input.value || document.activeElement === input);
  }
  $('head').classList.toggle('searching', searches.some((b) => b.classList.contains('open') && !b.hidden && !b.parentNode.hidden));
}
function endSearch(box) {
  const input = box.querySelector('input');
  if (input.value) { input.value = ''; input.dispatchEvent(new Event('input', { bubbles: true })); }
  input.blur();
  renderSearch();
}
for (const box of searches) {
  for (const what of ['focusin', 'focusout', 'input']) box.addEventListener(what, renderSearch);
  const wipe = box.querySelector('.wipe');
  wipe.addEventListener('mousedown', (e) => e.preventDefault());   // it's not to close before it's been clicked
  wipe.addEventListener('click', (e) => { e.preventDefault(); endSearch(box); });
}

// ---------- live feed ----------

let feed = null;
// What the other scripts want to hear: all of what the feed says each time,
// and what the page was told when it opened.
// `onNew` comes after the form for a new download was drawn, `onJob` adds to
// what's asked for with it.
// `onDetail` is told of the download that's open, `onSettings` when they changed,
// `onPlay` of what the player plays, or of nothing once it's over.
// `onRow` hears of each row of what's on the way, `onForm` gets what's about
// to be sent. `onEnded` comes when what's played has come to its end,
// and `onClosed` when the player is closed.
const onFeed = [], onStart = [], onNew = [], onJob = [], onDetail = [], onSettings = [], onRow = [], onForm = [], onEnded = [], onClosed = [], onPlay = [];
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
    onFeed.forEach((hear) => hear(data));
  };
  feed.onerror = () => banner('Lost the connection to godl. Trying again…');
}
// A hidden page needs no updates, and with nobody watching the daemon
// stops making them.
document.addEventListener('visibilitychange', () => {
  if (document.hidden) leaveFeed(); else connectFeed();
  stillWater(document.hidden);
});

// ---------- choosing from a list ----------
//
// Tick one, and shift-click another to tick (or untick) everything in
// between. Whether shift is held is noted on pointerdown: the click that a
// <label> passes on to its box doesn't reliably say.

let shiftHeld = false;
document.addEventListener('pointerdown', (e) => { shiftHeld = e.shiftKey; }, true);
document.addEventListener('keydown', (e) => { if (e.key === ' ' || e.key === 'Enter') shiftHeld = e.shiftKey; }, true);
// Firefox lets a click with shift on a label do nothing to its box.
document.addEventListener('click', (e) => {
  const label = e.shiftKey && !e.target.closest('input, button, a') && e.target.closest('label');
  if (label && label.control) { e.preventDefault(); label.control.click(); }
});

// A ring shows where the keyboard is; after a tap it's only in the way.
document.addEventListener('keydown', () => page.classList.add('keys'), true);
document.addEventListener('pointerdown', () => page.classList.remove('keys'), true);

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

// A few choices side by side, of which one is on: [value, label].
function choices(box, list, now, pick) {
  box.pick = pick;
  const key = JSON.stringify(list);
  if (box.key !== key) {
    box.key = key;
    box.setAttribute('role', 'radiogroup');
    box.replaceChildren(...list.map(([value, label]) => el('button', { type: 'button', role: 'radio', class: 'chip', text: label, onclick: () => box.pick(value) })));
  }
  [...box.children].forEach((b, i) => b.setAttribute('aria-checked', String(list[i][0] === now)));
}

// ---------- the water ----------
//
// Its surface is the speed of the last seconds, with waves on it. The whole
// of it is one shape that moves to the left. It's drawn twice a second, for
// a while ahead, and only slid along in between, which costs next to
// nothing. With nothing going on it stands still.

const FLOW = 26;      // how far it moves in a second
const LAG = 1.5;      // how far behind its right end is, where everything is known by then
const AHEAD = 5;      // for how many seconds more it's drawn
const HIGH = 96;      // as in app.css
const CALM = 0.15;    // how high its waves are with nothing going on

const flow = {
  trace: [],          // {t, v, raw, amp}: when, the speed evened out and as it was, how high the waves are
  speed: 0, busy: false,
  top: 0, peak: 0,    // the speed that reaches the top, and where that is while it changes
  clock: 0, since: 0, // its own time, which stands still when it does
  w: 0, timer: 0, frame: 0, slide: null,
};
const lessMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
const flowTime = () => flow.clock + (flow.since ? (performance.now() - flow.since) / 1000 : 0);

function setFlow(speed, busy) {
  Object.assign(flow, { speed, busy });
  page.classList.toggle('flowing', busy && !lessMotion.matches);
  if (busy ? !flow.timer : !flow.trace.length) tickWater();
}

function tickWater() {
  const { trace, speed, busy } = flow, still = lessMotion.matches;
  if (still) trace.length = 0;
  if (busy && !flow.timer && !still && !document.hidden) {
    flow.since = performance.now();
    flow.timer = setInterval(tickWater, 500);
  }
  const t = flowTime(), last = trace[trace.length - 1];
  const near = (from, to, by, enough) => (Math.abs(to - from) < enough ? to : from + (to - from) * by);
  const want = busy ? (speed > 0 ? 1 : 0.5) : CALM;
  trace.push({ t, raw: speed, v: last ? near(last.v, speed, 0.3, 512) : speed, amp: last ? near(last.amp, want, 0.2, 0.01) : want });
  while (trace.length > 2 && trace[1].t < t - Math.max(90, flow.w / FLOW + LAG)) trace.shift();
  // What counts as fast is what the last minute and a half has seen, with
  // some room above: changing it means drawing all the time for a moment.
  const max = trace.reduce((m, p) => Math.max(m, p.v), 0);
  if (max > flow.top || (max > 0 && max < flow.top * 0.45)) flow.top = max * 1.25;
  if (!last) flow.peak = flow.top;
  if (flow.timer && !busy && trace.every((p) => !p.v && p.amp === CALM)) stopWater();
  drawWater();
  if (pointed !== null) renderSpeed(true);
}
function stopWater() {
  clearInterval(flow.timer);
  Object.assign(flow, { clock: flowTime(), since: 0, timer: 0 });
}
function stillWater(on) {
  if (on) { stopWater(); flow.trace.length = 0; } else tickWater();
}

function drawWater() {
  cancelAnimationFrame(flow.frame);
  const { trace, w } = flow;
  if (!trace.length || !w) return;
  const off = flow.top - flow.peak;
  flow.peak = Math.abs(off) < flow.top * 0.01 || !flow.timer ? flow.top : flow.peak + off * 0.06;
  const from = (flowTime() - LAG) * FLOW - w, gap = w > 900 ? 8 : 6;
  let d = '', i = 0;
  for (let k = Math.floor(from / gap); k * gap <= from + w + AHEAD * FLOW + gap; k++) {
    const u = k * gap, t = u / FLOW;
    while (i < trace.length - 2 && trace[i + 1].t <= t) i++;
    const a = trace[i], b = trace[i + 1] || a, part = b.t > a.t ? Math.min(1, Math.max(0, (t - a.t) / (b.t - a.t))) : 1;
    const mix = (key) => a[key] + (b[key] - a[key]) * part;
    const high = 0.08 + (flow.peak ? 0.54 * Math.min(1.1, mix('v') / flow.peak) : 0) + 0.02 * Math.sin(u / 40)
      + mix('amp') * (0.17 * Math.sin(u / 58) + 0.1 * Math.sin(u / 31 + 1.3) + 0.035 * Math.sin(u / 15 + 2.1));
    d += (d ? 'L' : 'M') + (u - from).toFixed(1) + ' ' + (HIGH * (1 - high)).toFixed(1);
  }
  const near = $('near'), [body, line] = near.children;
  line.setAttribute('d', d);
  body.setAttribute('d', d + 'V' + HIGH + 'H-8Z');
  if (flow.slide) flow.slide.cancel();
  flow.slide = null;
  if (!flow.timer) return;
  if (flow.peak !== flow.top) { flow.frame = requestAnimationFrame(drawWater); return; }
  flow.slide = near.animate([{ transform: 'translateX(0)' }, { transform: 'translateX(' + -AHEAD * FLOW + 'px)' }], { duration: AHEAD * 1000, fill: 'forwards' });
}

// The one behind comes round again every 780.
function widen() {
  const w = page.clientWidth;
  if (w === flow.w) return;
  flow.w = w;
  $('near').setAttribute('width', w + AHEAD * FLOW + 16);
  const far = $('far'), wide = w + 780;
  far.setAttribute('width', wide);
  let d = '';
  for (let x = 0; x <= wide + 10; x += 10) {
    const a = (x / 780) * 2 * Math.PI;
    d += (d ? 'L' : 'M') + x + ' ' + (HIGH * (0.4 - 0.12 * Math.sin(a * 3 + 0.6) - 0.07 * Math.sin(a * 5 + 2) - 0.02 * Math.sin(a * 11))).toFixed(1);
  }
  far.firstElementChild.setAttribute('d', d + 'V' + HIGH + 'H0Z');
  drawWater();
}
widen();
window.addEventListener('resize', widen);

// ---------- the speed ----------
//
// Pointing at the surface reads out what it was at that moment.

let pointed = null;   // how far across the page

function sumUp() {
  const s = { down: 0, up: 0, active: 0, queued: 0, paused: 0, seeding: 0, left: 0 };
  for (const j of state.jobs.values()) {
    s.down += j.speed || 0;
    s.up += j.upload || 0;
    if (s[j.status] !== undefined) s[j.status]++;
    if (j.status === 'active' && !j.torbox_only) s.left = j.eta < 0 || s.left < 0 ? -1 : Math.max(s.left, j.eta);
  }
  return s;
}
function headline(s) {
  const going = [s.active && s.active + ' on the way', s.queued && s.queued + ' waiting'].filter(Boolean).join(', ');
  const text = going || (s.seeding ? s.seeding + ' uploading' : s.paused ? 'Everything is paused' : 'Nothing on the way');
  return s.active && s.left > 0 ? text + ' · ' + left(s.left) : text;
}

let readAt = 0, readLater = 0;
function renderSpeed(now) {
  const s = sumUp();
  const speed = s.active ? s.down : s.up;
  setFlow(speed, s.active > 0 || s.up > 0);
  const act = s.active || s.queued ? 'pause' : s.paused ? 'play' : '';
  $('all').hidden = !act;
  set(allLast, 'act', act, () => {
    if (!act) return;
    const label = act === 'pause' ? 'Pause all' : 'Resume all';
    setIcon($('all').firstElementChild, act);
    $('all').title = label;
    $('all').setAttribute('aria-label', label);
  });
  let value = speed, text = headline(s);
  if (pointed !== null && flow.timer) {
    const t = flowTime() - LAG - (flow.w - pointed) / FLOW;
    const at = flow.trace.reduce((a, b) => (Math.abs(b.t - t) < Math.abs(a.t - t) ? b : a));
    value = at.raw;
    text = Math.max(1, Math.round(flowTime() - at.t)) + ' s ago';
  } else if (!now && Date.now() < readAt + 900) {
    // Twice a second is too fast to read. This may have been the last word, though.
    readLater = readLater || setTimeout(renderSpeed, readAt + 900 - Date.now(), true);
    return;
  }
  clearTimeout(readLater);
  readLater = 0;
  readAt = Date.now();
  const [n, unit] = value > 0 ? sized(value) : ['0', 'MiB'];
  set(allLast, 'n', n, (v) => { $('v-n').textContent = v; $('v-n').parentNode.classList.toggle('long', v.length > 3 && !v.includes('.')); });
  set(allLast, 'unit', unit + '/s', (v) => ($('v-u').textContent = v));
  set(allLast, 'text', text, (v) => ($('v-cap').textContent = v));
}
const allLast = { last: {} };

$('all').addEventListener('click', async () => {
  const go = allLast.last.act === 'play';
  try {
    const r = await api('POST', 'api/jobs/action', { ids: [], action: go ? 'resume-all' : 'pause-all' });
    if (r.note) toast(r.note);
  } catch (err) { sorry(err); }
});

function pointAt(x) {
  pointed = x;
  $('at').hidden = x === null;
  if (x !== null) $('at').style.transform = 'translateX(' + x + 'px)';
  renderSpeed(true);
}
$('top').addEventListener('pointermove', (e) => {
  if (e.pointerType !== 'mouse' || here.view !== 'downloads') return;
  const at = $('surf').getBoundingClientRect();
  const on = flow.timer > 0 && e.clientY >= at.top && e.clientY <= at.bottom && !e.target.closest('button, input');
  if (on || pointed !== null) pointAt(on ? e.clientX : null);
});
$('top').addEventListener('pointerleave', () => { if (pointed !== null) pointAt(null); });

// ---------- downloads ----------

const WORDS = { active: 'On the way', queued: 'Waiting', paused: 'Paused', failed: 'Failed', completed: 'Ready to open', seeding: 'Uploading', canceled: 'Canceled' };
const over = (j) => j.status === 'completed' || j.status === 'canceled';
// Here to be opened, which one that's being uploaded to others is too.
const ready = (j) => j.status === 'completed' || j.status === 'seeding';
// It may only be in the TorBox account.
const isHere = (j) => ready(j) && !j.torbox_only;

// Any address godl can fetch a file from.
const WEB = /^(https?|ftps?|sftp):\/\//i;

function jobName(j) {
  if (j.rename) return j.rename;
  if (j.name) return j.name;
  if (j.type === 'webdav') return base(j.source.split(':').slice(1).join(':')) || j.source;
  if (j.type === 'url' && base(j.output)) return base(j.output);
  if (j.type === 'torrent') {
    const m = /[?&]dn=([^&]+)/.exec(j.source);
    if (m) { try { return decodeURIComponent(m[1].replace(/\+/g, ' ')); } catch { /* fall through */ } }
    // One that was sent or fetched is kept under a name of godl's making.
    if (!j.source.startsWith('magnet:')) return base(j.source).replace(/\.torrent$/i, '').replace(/^[0-9a-f]{8}-/, '');
  }
  return j.source.replace(WEB, '').replace(/^www\./, '');
}

function jobFrom(j) {
  if (j.type === 'torrent') return j.via === 'torbox' ? 'TorBox' : 'Torrent';
  if (j.type === 'webdav') return j.source.split(':')[0];
  const m = /^[a-z]+:\/\/(?:[^@/]*@)?(?:www\.)?([^/:?#]+)/i.exec(j.source);
  return m ? m[1] : j.source;
}

function jobKind(j) {
  if (j.sound) return 'note';
  const type = typeOf(jobName(j));
  if (j.type === 'social') return type || (j.files > 1 ? 'folder' : 'film');
  if (type) return type;
  if (j.type === 'webdav' && j.source.endsWith('/')) return 'folder';
  return j.type !== 'torrent' ? 'file' : ready(j) && j.files > 1 ? 'folder' : 'torrent';
}

// Whether there's something to play, going by its files if they're known.
// A torrent plays while it's still arriving, but not by way of TorBox,
// whose files come one after another.
function playable(j, files) {
  if (j.torbox_only) return false;
  const type = jobKind(j);
  if (files && files.length ? !files.some((f) => isMedia(typeOf(f.path))) : !isMedia(type) && !(type === 'torrent' && !ready(j))) return false;
  return ready(j) || (j.type === 'torrent' && j.status === 'active' && j.total > 0 && j.via !== 'torbox');
}
// How much of it is still to be watched, if it was begun.
const unseen = (j) => (ready(j) && j.watched && j.watched.length > 0 ? Math.max(1, j.watched.length - j.watched.at) : 0);

function play(j) {
  seen(j);
  openPlayer({ kind: 'job', job: j.id }, jobName(j), j.id);
}
// Takes the dot off it.
function seen(j) {
  if (!j.fresh) return;
  j.fresh = false;
  renderJobs();
  api('POST', 'api/jobs/action', { ids: [j.id], action: 'seen' }).catch(() => {});
}

async function seenAll() {
  for (const j of state.jobs.values()) j.fresh = false;
  renderJobs();
  try { await api('POST', 'api/jobs/action', { action: 'seen-all' }); } catch (err) { sorry(err); }
}

// In the apps a finished file is opened by whichever app the phone has for
// it. This is where the one file of a download is, or "".
function phoneFile(j) {
  if (!inApp() || j.status !== 'completed' || j.torbox_only) return '';
  if (j.unpacked) return '';
  return j.type === 'url' ? j.output : typeOf(jobName(j)) ? j.output + '/' + (j.folder ? j.folder + '/' : '') + jobName(j) : '';
}
// All of its files, if they're as many as anyone means to send at once. Of
// more than one that's only known of the download that's opened.
function phoneFiles(j) {
  const one = phoneFile(j), all = inApp() && isHere(j) && D.id === j.id && D.data ? D.data.files : [];
  return one ? [one] : all.length <= 50 ? all.map((f) => j.output + '/' + f.path) : [];
}
const openFile = (path) => (location.href = 'godl-open:' + encodeURIComponent(path));
const shareFiles = (paths) => (location.href = 'godl-share:' + paths.map(encodeURIComponent).join());

// What a running one is busy with, if it isn't downloading yet.
function busy(j) {
  if (j.status !== 'active' || !j.phase || j.phase === 'from TorBox') return '';
  return j.phase[0].toUpperCase() + j.phase.slice(1);
}
// Why one waits.
const whyWaits = (j) => (j.phase ? j.phase[0].toUpperCase() + j.phase.slice(1) : 'Starts when another one is done');
const unpacking = (j) => j.status === 'active' && /^unpacking/.test(j.phase || '');
// The folder of its kind that it was put in.
function sortedTo(j) {
  if (!state.info.settings || !state.info.settings.sort) return '';
  const dir = j.type === 'url' ? j.output.replace(/[\\/][^\\/]*$/, '') : j.output;
  return FOLDERS.some(([type]) => kindFolder(type) === dir) ? 'In ' + base(dir) : '';
}
// How much of it is there, or null if there's no telling.
const partOf = (j) => (j.total > 0 ? Math.min(1, j.done / j.total).toFixed(4) : j.status === 'active' ? null : '0');
const sofar = (j) => (j.total > 0 ? percent(j.done, j.total) + ' of ' + bytes(j.total) : j.done > 0 ? bytes(j.done) + ' so far' : '');
const sizeIs = (j) => joined([j.files > 1 && count(j.files, 'file'), (j.total > 0 || j.done > 0) && bytes(Math.max(j.total, j.status === 'completed' ? j.done : 0) || j.done)]);

// In the list there's no room for more than what's wrong.
function whyFailed(j, brief) {
  const what = (j.error || 'It failed').replace(/ \(auto-retry [^)]*\)$/, '').replace(/^[a-z]+(['’][a-z]+)? /, (w) => w[0].toUpperCase() + w.slice(1));   // but no name like yt-dlp:
  const s = j.retry, again = s > 0 ? '. Trying again in ' + (s <= 100 ? s + ' s' : s < 7200 ? Math.round(s / 60) + ' min' : Math.round(s / 3600) + ' h') : '';
  // What a video site refuses, godl has words for.
  if (j.why) return (j.refusal && !brief ? j.refusal[0].replace(/\.$/, '') : j.why) + again;
  if (brief && /^sha256 mismatch/.test(what)) return 'It isn’t what the checksum is for';
  return what.replace(/\.$/, '') + again;
}

// What's said of one below its name: in one line on a phone, and beside the
// columns on a computer.
function jobLine(j, wide) {
  const sent = inTelegram(j);
  if (!sent || !isHere(j)) return ownLine(j, wide);
  return j.telegram.state === 'sent' ? joined([ownLine(j, wide), sent]) : sent;
}
function ownLine(j, wide) {
  switch (j.status) {
    case 'active':
      if (busy(j)) return busy(j);
      if (!j.done && !j.speed) return wide ? joined(['Starting…', jobFrom(j)]) : 'Starting…';
      if (wide) return joined([j.total > 0 ? bytes(j.total) : bytes(j.done) + ' so far', jobFrom(j)]);
      return joined([j.total > 0 ? percent(j.done, j.total) : bytes(j.done) + ' so far', j.speed > 0 && rate(j.speed), j.eta >= 0 && left(j.eta)]);
    case 'queued': return joined([wide || !j.done ? j.total > 0 && bytes(j.total) : sofar(j), whyWaits(j)]);
    case 'paused': return joined([(wide || !j.done) && j.total > 0 ? bytes(j.total) : sofar(j), j.held ? 'paused with ' + (j.from || 'its channel') : wide ? jobFrom(j) : 'Paused']);
    case 'failed': return whyFailed(j, true);
    case 'seeding': return joined([sizeIs(j), j.upload > 0 ? 'uploading ' + rate(j.upload) : 'uploading']);
    case 'canceled': return sofar(j) || jobFrom(j);
    default: return j.torbox_only ? joined(['In your TorBox account', sizeIs(j)]) : unseen(j) ? unseenLine(j) : joined([j.from ? 'from ' + j.from : sortedTo(j), sizeIs(j), (j.note && j.note[0].toUpperCase() + j.note.slice(1).replace(/: .*/, '')) || ((j.fresh || !sizeIs(j)) && ago(j.ended || j.created))]);
  }
}
const unseenLine = (j) => left(unseen(j)).replace(/ left$/, ' left to ') + (jobKind(j) === 'note' ? 'hear' : 'watch');

// One that failed part of the way goes on from there; trying again starts
// it over.
const resumable = (j) => j.status === 'paused' || (j.status === 'failed' && j.done > 0 && !(j.total > 0 && j.done >= j.total));

// The thing most likely wanted of a download: [action, label, pictogram].
function nextStep(j) {
  switch (j.status) {
    case 'active': return unpacking(j) ? ['pause', 'Stop unpacking', 'close'] : j.source.startsWith('tv:') ? ['pause', 'Stop recording', 'stop'] : ['pause', 'Pause', 'pause'];
    case 'queued': return ['resume', j.due ? 'Start now anyway' : 'Start now', 'play'];
    case 'seeding': return ['cancel', 'Stop uploading', 'stop'];
    case 'paused': return ['resume', 'Resume', 'play'];
    case 'failed': return [resumable(j) ? 'resume' : 'retry', j.retry > 0 ? 'Try now' : 'Try again', 'retry'];
    case 'canceled': return ['retry', 'Download again', 'retry'];
    default: return j.torbox_only ? ['download-here', 'Download here', 'download'] : null;
  }
}

// ---------- their rows ----------

// On its way it's a glass of its own, filling up; once it's here it's a
// line in a list.
function makeRow(j, own) {
  const id = j.id, name = el('b'), s1 = el('span', { class: own ? 's1' : '' }), s2 = own ? el('span', { class: 's2' }) : null;
  const link = el('a', { class: 'x', href: address('downloads', id) }, name, s1, s2);
  const row = { own, name, s1, s2, link, pic: tile('file'), last: {}, act: el('span', { class: 'does' }) };
  if (own) {
    row.water = el('span', { class: 'w', 'aria-hidden': 'true' }, ...['back', 'full', 'front'].map((c) => el('i', { class: c })));
    row.cols = [0, 1, 2].map((i) => el('span', { class: 'c n c' + i }));
  } else {
    row.dot = el('i', { class: 'new', role: 'img', 'aria-label': 'Not opened yet', hidden: true });
  }
  row.li = el('li', { class: own ? 'gl dl' : 'row' }, row.water, row.pic, link, ...(row.cols || []), row.dot, row.act, tick());
  link.addEventListener('click', (e) => {
    if (e.ctrlKey || e.metaKey) return;
    if (state.selecting || e.shiftKey) { e.preventDefault(); selectJob(id, !state.selected.has(id)); return; }
    // Looking from one to the next isn't worth a step back each.
    if (here.at.length && beside.matches) { e.preventDefault(); go(address('downloads', id), true); }
  });
  // A long press starts selecting.
  row.li.addEventListener('contextmenu', (e) => {
    if (!byFinger || state.selecting) return;
    e.preventDefault();
    selectJob(id, true);
  });
  // iOS doesn't say of a press that it was long.
  if (onIphone()) longPress(row.li, () => { if (!state.selecting) selectJob(id, true); });
  return row;
}
function longPress(node, does) {
  let timer = 0, from = [0, 0], done = 0;
  const off = () => { clearTimeout(timer); if (done) done = Date.now(); };
  node.addEventListener('pointerdown', (e) => {
    from = [e.clientX, e.clientY];
    done = 0;
    clearTimeout(timer);
    timer = setTimeout(() => { done = Date.now(); does(); }, 500);
  });
  node.addEventListener('pointermove', (e) => { if (Math.hypot(e.clientX - from[0], e.clientY - from[1]) > 10) off(); });
  for (const what of ['pointerup', 'pointercancel', 'pointerleave']) node.addEventListener(what, off);
  // Letting go isn't a tap as well.
  node.addEventListener('click', (e) => {
    if (done && Date.now() - done < 400) { e.preventDefault(); e.stopPropagation(); }
    done = 0;
  }, true);
}
let byFinger = false;
document.addEventListener('pointerdown', (e) => { byFinger = e.pointerType === 'touch'; }, true);

// A film's button has a ring around it, for how far it was watched.
function ring(part) {
  const all = 2 * Math.PI * 19;
  const arc = (props) => svgEl('circle', Object.assign({ cx: 22, cy: 22, r: 19 }, props));
  return svgEl('svg', { class: 'gone', viewBox: '0 0 44 44', 'aria-hidden': 'true' }, arc({}), arc({ 'stroke-dasharray': (part * all).toFixed(1) + ' ' + all.toFixed(1) }));
}

function updateRow(row, j) {
  const { last } = row, id = j.id, now = () => state.jobs.get(id);
  set(row, 'name', jobName(j), (v) => { row.name.textContent = v; row.name.title = v; });
  set(row, 'kind', jobKind(j), (v) => setTile(row.pic, v));
  const landed = state.landing.has(id);
  const line = landed && !j.torbox_only ? joined(['It is here', sizeIs(j)]) : jobLine(j);
  set(row, 's1', line, (v) => (row.s1.textContent = v));
  set(row, 'landed', landed, (v) => {
    if (row.own) row.li.classList.toggle('landed', v);
    if (v) row.li.append(el('i', { class: 'ripple' }));
  });
  if (row.own) {
    const active = j.status === 'active';
    set(row, 'status', landed ? 'landed' : j.status, (v) => (row.li.dataset.s = v));
    set(row, 's2', landed ? line : jobLine(j, true), (v) => { row.s2.textContent = v; row.s2.title = v; });
    const part = landed ? '1' : partOf(j);
    set(row, 'part', part, (v) => {
      row.water.classList.toggle('tide', v === null);
      pour(row);
      row.water.hidden = v !== null && !+v && j.status !== 'active';
    });
    const first = state.next === id;
    const cols = landed ? ['', '', ''] : [
      j.total > 0 && j.status !== 'failed' && (active || j.done > 0) ? percent(j.done, j.total) : '',
      active && j.speed > 0 ? rate(j.speed) : '',
      active ? (j.eta >= 0 ? left(j.eta) : '') : j.status === 'queued' ? (first && !j.due ? 'Next' : 'Waiting') : j.status === 'paused' ? 'Paused' : ''];
    cols.forEach((c, i) => set(row, 'c' + i, c, (v) => (row.cols[i].textContent = v)));
    onRow.forEach((hear) => hear(row, j));
  } else {
    set(row, 'fresh', !!j.fresh, (v) => (row.dot.hidden = !v));
  }

  const step = nextStep(j), opens = phoneFile(j), plays = !row.own && playable(j), togo = plays && unseen(j);
  const gone = togo ? Math.round((j.watched.at / j.watched.length) * 60) / 60 : 0;
  const what = landed ? 'landed' : plays ? 'play' + gone : opens ? 'open' : step && j.status !== 'seeding' ? step.join() : 'next';
  set(row, 'act', what, () => {
    let b;
    if (landed) b = el('span', { class: 'rb', role: 'img', 'aria-label': 'Finished' }, icon('check'));
    else if (plays) {
      b = round(togo ? 'Go on from where you stopped' : 'Play', 'play', () => play(now()));
      if (togo) b.prepend(ring(gone));
    } else if (opens) b = round('Open', 'open', () => { seen(now()); openFile(phoneFile(now())); });
    else if (what === 'next') b = el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next'));
    else b = round(step[1], step[2], () => jobAction([id], step[0]));
    row.act.replaceChildren(b);
  });
  showSelected(row, id);
  return last;
}

// How far a glass is filled, in pixels: what moves by per cent, a browser
// doesn't leave to the graphics part, and then has work to do all the time.
let glass = 0;
function pour(row) {
  const { part } = row.last;
  row.water.style.transform = part === null ? '' : glass ? 'translateX(' + ((part - 1) * glass).toFixed(1) + 'px)' : 'translateX(-100%)';
}
function measureGlass() {
  const first = $('rows-now').firstElementChild, wide = first ? first.clientWidth : 0;
  if (!wide || wide === glass) return;
  glass = wide;
  $('rows-now').style.setProperty('--wide', wide + 'px');
  for (const row of state.rows.values()) if (row.own) pour(row);
}

function applyJobs(list) {
  const first = !state.loaded, was = state.jobs;
  state.order = list.map((j) => j.id);
  state.jobs = new Map(list.map((j) => [j.id, j]));
  state.loaded = true;
  if (!first) {
    for (const j of list) {
      const before = was.get(j.id);
      if (before && before.status === 'active' && ready(j)) land(j.id);
    }
  }
  let gone = false;
  for (const id of state.selected) if (!state.jobs.has(id)) { state.selected.delete(id); gone = true; }
  // With what's over it, which was about those that are gone.
  if (gone && !state.selected.size) closeLayers(layers.length);
  settle(first);
  renderJobs();
  renderSpeed();
  renderTitle();
  if (first) renderHead();
  if (here.view === 'downloads' && here.at.length) {
    // One taken off the list here closes. What's become of any other is said.
    if (state.removed.has(here.at[0]) && !state.jobs.has(here.at[0])) closeLayers(layers.length).then(() => goUp()); else renderDetail();
  }
}

// One that's just come in stays where it is for a moment, so that it's
// seen, and then goes to those that are ready.
state.landing = new Set();
function land(id) {
  state.landing.add(id);
  setTimeout(() => {
    state.landing.delete(id);
    renderJobs();
    const row = state.rows.get(id);
    if (row && !row.own) row.li.classList.add('arrived');
  }, 2600);
}

// ---------- sorting and filtering ----------
//
// Every order starts the way that's usually wanted: biggest, fastest,
// furthest along.

const RANK = { active: 0, queued: 1, paused: 2, failed: 3, canceled: 4, seeding: 5, completed: 6 };
const fraction = (j) => (j.total > 0 ? j.done / j.total : j.status === 'completed' ? 1 : 0);
const JOB_ORDER = {
  name: (a, b) => collator.compare(jobName(a), jobName(b)),
  size: (a, b) => b.total - a.total,
  progress: (a, b) => fraction(b) - fraction(a),
  speed: (a, b) => (b.speed || 0) - (a.speed || 0),
  // Those without an estimate come after all that have one.
  eta: (a, b) => (a.eta < 0) - (b.eta < 0) || a.eta - b.eta,
  status: (a, b) => RANK[a.status] - RANK[b.status],
};
const JOB_SORTS = { newest: 'Newest', name: 'Name', size: 'Size', progress: 'Progress', speed: 'Speed', eta: 'Time left', status: 'State' };

// Whether it's waiting for its turn without anything of it here yet.
const inLine = (j) => j.status === 'queued' && !(j.done > 0);

function sortJobs(list, usual, always) {
  const by = !always && JOB_ORDER[prefs.jobs], way = !always && prefs.jobsRev ? -1 : 1;
  const pos = new Map(state.order.map((id, i) => [id, i]));
  const newest = (a, b) => pos.get(b.id) - pos.get(a.id);
  // Newest first where it's a tie, or equal rows would swap on every update.
  return list.sort(by ? (a, b) => way * by(a, b) || newest(a, b) : (a, b) => way * usual(a, b, newest));
}
// Newest first, but those waiting come after the others in the order
// they'll start in. Pausing one never moves it.
const onTheWay = (a, b, newest) => inLine(a) - inLine(b) || (inLine(a) ? byTurn(a, b, newest) : newest(a, b));
const byTurn = (a, b, newest) => (a.turn || 0) - (b.turn || 0) || -newest(a, b);
const latest = (a, b, newest) => (b.ended || b.created) - (a.ended || a.created) || newest(a, b);

let only = '';   // the status asked for
function listed() {
  const q = $('job-filter').value.trim().toLowerCase(), now = [], done = [], off = [];
  for (const j of state.jobs.values()) {
    if (only && j.status !== only) continue;
    if (q && !(jobName(j) + ' ' + j.source + ' ' + j.output).toLowerCase().includes(q)) continue;
    (state.landing.has(j.id) ? now : ready(j) ? done : j.status === 'canceled' ? off : now).push(j);
  }
  return [sortJobs(now, onTheWay), sortJobs(done, latest), sortJobs(off, latest)];
}

function relistJobs() {
  moreJobs.reset();
  renderJobs();
}
$('job-filter').addEventListener('input', relistJobs);
$('show-all').addEventListener('click', () => { only = ''; endSearch($('job-find')); relistJobs(); });
$('only').addEventListener('click', () => { only = ''; relistJobs(); });

// The menus for an order: `what` is where it's remembered.
function sortMenu(what, sorts, redraw) {
  const now = prefs[what] || Object.keys(sorts)[0];
  const to = (by, rev) => () => { Object.assign(prefs, { [what]: by, [what + 'Rev']: rev }); savePrefs(); redraw(); };
  return [
    'Sort by',
    ...Object.entries(sorts).map(([by, text]) => ({ text, on: by === now, do: to(by, false) })),
    null,
    { text: prefs[what + 'Rev'] ? 'The usual way round' : 'The other way round', icon: 'sort', do: to(now, !prefs[what + 'Rev']) },
  ];
}
$('job-more').addEventListener('click', () => {
  const counts = {};
  for (const j of state.jobs.values()) counts[j.status] = (counts[j.status] || 0) + 1;
  const some = Object.keys(WORDS).filter((s) => counts[s] || s === only), fresh = [...state.jobs.values()].some((j) => j.fresh);
  openMenu($('job-more'), [
    { text: 'Select', icon: 'select', do: () => { selectingAsked = true; startSelecting(); renderSelection(); } },
    { text: 'Sort by', icon: 'sort', note: JOB_SORTS[prefs.jobs || 'newest'], more: () => sortMenu('jobs', JOB_SORTS, relistJobs) },
    { text: 'Show', icon: 'filter', note: only ? WORDS[only] : 'All', more: () => ['Show',
      ...['', ...some].map((s) => ({ text: WORDS[s] || 'All', note: String(s ? counts[s] || 0 : state.jobs.size), on: s === only, do: () => { only = s; relistJobs(); } }))] },
    ...(fresh ? [null, { text: 'Mark all as seen', icon: 'check', do: seenAll }] : []),
  ]);
});

// Puts the rows of `jobs` into a list, moving as few as it can.
function place(ul, jobs, own) {
  const keep = new Set(jobs.map((j) => state.rows.get(j.id)).filter((row) => row && row.own === own).map((row) => row.li));
  for (const li of [...ul.children]) if (!keep.has(li)) li.remove();
  let next = ul.firstChild;
  for (const j of jobs) {
    let row = state.rows.get(j.id);
    if (!row || row.own !== own) {
      if (row) row.li.remove();
      row = makeRow(j, own);
      state.rows.set(j.id, row);
    }
    updateRow(row, j);
    if (row.li === next) next = next.nextSibling; else ul.insertBefore(row.li, next);
  }
}

const moreJobs = growing('div', renderJobs);
$('list').append(moreJobs.end);

function renderJobs() {
  if (!state.loaded) return;
  const focused = document.activeElement;
  const [now, done, off] = listed();
  state.shown = [...now, ...done, ...off];
  $('h-done').textContent = done.length && done.every((j) => j.torbox_only) ? 'In your TorBox account' : WORDS.completed;
  state.next = sortJobs([...state.jobs.values()].filter((j) => j.status === 'queued' && !j.due), byTurn, true).map((j) => j.id)[0];
  let room = moreJobs.n;
  const lists = [now, done, off].map((jobs) => { const some = jobs.slice(0, room).map((j) => j.id); room -= some.length; return some; }), moved = rowsMove(lists);
  for (const [id, row] of state.rows) if (!state.jobs.has(id)) { row.li.remove(); state.rows.delete(id); }
  room = moreJobs.n;
  for (const [ul, jobs, own, card] of [[$('rows-now'), now, true], [$('rows-done'), done, false, $('card-done')], [$('rows-off'), off, false, $('card-off')]]) {
    place(ul, jobs.slice(0, room), own);
    if (card) card.hidden = !jobs.length || !room;
    room = Math.max(0, room - jobs.length);
  }
  $('rows-now').hidden = !now.length;
  moreJobs.of(state.shown.length);
  $('list').classList.toggle('many', Math.min(state.shown.length, moreJobs.n) > STEP);
  measureGlass();
  if (moved) moved();
  if (focused !== document.activeElement && focused.isConnected) focused.focus({ preventScroll: true });

  $('only').hidden = !only;
  if (only) $('only').replaceChildren(WORDS[only], icon('close'));
  $('nomatch').hidden = state.shown.length > 0;
  const q = $('job-filter').value.trim();
  $('nomatch-text').textContent = q ? 'No download matches “' + q + '”.' : 'There’s none like that any more.';
  let going = 0, fresh = false;
  for (const j of state.jobs.values()) { if (j.status === 'active' || j.status === 'queued') going++; if (j.fresh) fresh = true; }
  $('leaving').hidden = !onIphone() || !going;
  set(navLast, 'n', going, (n) => { $('nav-n').textContent = n; $('nav-n').hidden = !n; });
  set(navLast, 'new', fresh && here.view !== 'downloads', (v) => ($('nav-new').hidden = !v));
  renderSelection();
}
const navLast = { last: {} };

// How much fits beside a name depends on what else is open.
if (window.ResizeObserver) {
  new ResizeObserver(([e]) => {
    $('list').classList.toggle('narrow', e.contentRect.width < 780);
    measureGlass();
  }).observe($('list'));
}

// ---------- selecting downloads ----------

let jobAnchor = null;
let selectingAsked = false;   // by the menu, so it stays with none selected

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
  set(row, 'selected', state.selecting ? state.selected.has(id) : null, (v) => {
    row.li.classList.toggle('on', !!v);
    if (v === null) { row.link.removeAttribute('role'); row.link.removeAttribute('aria-checked'); return; }
    row.link.setAttribute('role', 'checkbox');
    row.link.setAttribute('aria-checked', String(v));
  });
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
  telegram: (j) => isHere(j) && !(j.telegram && /^(waiting|sending)$/.test(j.telegram.state)),
  remove: () => true,
};
function fitting(action) {
  const jobs = [...state.selected].map((id) => state.jobs.get(id)).filter(Boolean);
  const some = jobs.filter(FITS[action]);
  return some.length || action !== 'retry' || !jobs.every((j) => j.status === 'completed') ? some : jobs;
}

function renderSelection() {
  const n = state.selected.size;
  page.classList.toggle('selecting', state.selecting);
  $('selbar').hidden = !state.selecting;
  for (const [id, row] of state.rows) showSelected(row, id);
  if (!state.selecting) return;
  const all = state.shown.length > 0 && state.shown.every((j) => state.selected.has(j.id));
  $('sel-count').textContent = n ? n + ' selected' : 'Tap what you want';
  $('sel-all').textContent = all ? 'None' : 'All';
  $('sel-all').dataset.all = all ? '' : '1';
  $('bulk').querySelectorAll('button').forEach((b) => (b.disabled = !fitting(b.dataset.action).length));
}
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
  if (b.dataset.action === 'telegram') { if (await toTelegram(jobs.map((j) => j.id))) closeLayer(); return; }
  if (await jobAction(jobs.map((j) => j.id), b.dataset.action)) closeLayer();
});

// ---------- acting on downloads ----------

// Says whether it was done, rather than thought better of.
// Something is only done once it's been asked about: then that's asked, and
// it's sent again.
async function askedFor(ids, what, title, yes) {
  const r = await api('POST', 'api/jobs/action', Object.assign({ ids }, what)), asks = r.failed.filter((f) => f.ask);
  if (!asks.length) return r;
  if (!await ask(title, (asks.length > 1 ? count(asks.length, 'download') + ': ' : '') + sentence({ message: asks[0].error }), [[yes, true, 'chip bad']])) return null;
  const again = await api('POST', 'api/jobs/action', Object.assign({ ids: asks.map((f) => f.source), sure: true }, what));
  return { ok: r.ok + again.ok, failed: r.failed.filter((f) => !f.ask).concat(again.failed) };
}

async function jobAction(ids, action) {
  const jobs = ids.map((id) => state.jobs.get(id)).filter(Boolean), one = jobs.length === 1;
  const them = one ? '“' + jobName(jobs[0]) + '”' : count(jobs.length, 'download');
  let purge = false, from_torbox = [];
  if (action === 'remove') {
    // What was put in the TorBox account to be there.
    const kept = jobs.filter((j) => j.torbox_stays), there = jobs.every((j) => j.torbox_only), too = el('input', { type: 'checkbox' });
    const more = kept.length ? [el('label', { class: 'well line' }, el('b', { text: 'Also delete ' + (one || jobs.length === kept.length ? (one ? 'it' : 'them') : kept.length + ' of them') + ' from TorBox' }, there ? null : el('small', { text: 'Otherwise it stays in your account.' })), too, el('i', { class: 'sw' }))] : [];
    const how = there ? await ask('Remove ' + them + '?', (one ? 'It stays' : 'They stay') + ' in your TorBox account.', [['Remove from the list', 'list', 'cta']], more) : await ask('Remove ' + them + '?', 'Taking ' + (one ? 'it' : 'them') + ' off the list leaves the files where they are. ' + (state.info.bin ? 'Deleted files go to the ' + state.info.bin + '.' : 'Deleted files can’t be brought back.'), [
      ['Remove from the list', 'list', 'cta'], ['Remove and delete the files', 'files', 'chip bad'],
    ], more);
    if (!how) return false;
    purge = how === 'files';
    from_torbox = too.checked ? kept.map((j) => j.id) : [];
  } else if (action === 'retry' && jobs.some((j) => j.status === 'completed')) {
    if (!await ask('Download ' + them + ' again?', 'The finished ' + (one ? 'file is' : 'files are') + ' replaced.', [['Download again', true, 'cta']])) return false;
  }
  const gone = action === 'remove' ? ids : [], stay = (some) => some.forEach((id) => state.removed.delete(id));
  gone.forEach((id) => state.removed.add(id));
  try {
    const r = await askedFor(ids, { action, purge, from_torbox }, 'Delete for good?', 'Delete for good');
    if (!r) { stay(gone); return false; }
    stay(r.failed.map((f) => f.source));
    if (r.failed.length) toast((r.failed.length > 1 ? r.failed.length + ' couldn’t be changed: ' : '') + r.failed[0].error, true);
    else if (action === 'remove') toast(one ? 'Removed' : count(jobs.length, 'download') + ' removed');
    return true;
  } catch (err) { stay(gone); sorry(err); return false; }
}

// ---------- what the apps ask for ----------
//
// Its messages lead to a download, and other apps hand links to it. The
// page may be only just starting then, or have been out of sight for long;
// what covers it makes way.

const pause = (ms) => new Promise((done) => setTimeout(done, ms));
const fromApp = (what) => async (...given) => {
  while (!state.loaded) await pause(100);
  while (layers.length) await closeLayer();
  what(...given);
};
const withJob = (what) => fromApp(async (id) => {
  // Told of a moment ago, it may not be known here as finished yet.
  for (let n = 0; n < 100 && !ready(state.jobs.get(id) || {}); n++) await pause(100);
  const j = state.jobs.get(id);
  if (j) what(j);
});
window.godlShow = fromApp((id) => go(address('downloads', id)));
window.godlWatch = withJob(play);
window.godlOpen = withJob((j) => { seen(j); if (phoneFile(j)) openFile(phoneFile(j)); else go(address('downloads', j.id)); });
window.godlAdd = fromApp(() => go('#new'));
window.godlShare = fromApp(takeLinks);
window.godlTorrent = fromApp((name, data) => takeTorrent(new File([Uint8Array.from(atob(data), (c) => c.charCodeAt(0))], name)));
window.godlSay = (text) => toast(text, true);
// Whether what's behind the clock is dark even by day.
window.godlDark = () => !$('player').hidden;
// Whether a phone had better lie on its side for the film.
window.godlWide = () => video.videoWidth > video.videoHeight;

// ---------- new versions of godl ----------
//
// The Android app looks for them, gets them and has Android install them: see
// Updates.java. Here it says how that is, and hears what the user wants. On a
// computer the daemon does all that: see src/daemon/update.rs.

let update = null;
const tellApp = (what) => (location.href = 'godl-update:' + what);
const mayInstall = async () => update.allowed || ask('Let godl install its updates?', 'Android asks for this only once: turn on “Allow from this source” on the next screen, then come back here.', [['Go on', true, 'cta']]);

const RELEASES = 'https://github.com/haritejakoduri/godl/releases/latest';

function updateText() {
  const { step, version, size, part, looked, trouble, here, can } = update, next = 'godl ' + version;
  if (here && step === 'installing') return ['Installing ' + next + '…', 'godl starts again after that. Downloads go on afterwards.'];
  if (here && step === 'out') return [next + ' is out', trouble || (can ? 'It takes a moment, and downloads go on afterwards.' : 'Get it from godl’s page, and install it over this one.'), !can ? 'Get it' : trouble ? 'Try again' : 'Update'];
  if (step === 'looking') return ['Checking for updates…', ''];
  if (step === 'getting') return ['Getting ' + next + '…', part + '% of ' + bytes(size)];
  if (step === 'installing') return ['Installing ' + next + '…', 'godl closes for that. Downloads go on afterwards.'];
  if (step === 'out') return [next + ' is out', trouble || bytes(size), trouble ? 'Try again' : 'Update'];
  if (step === 'ready') return [next + ' is ready', trouble || (update.ask ? 'It takes a moment.' : 'It goes in once you’ve left godl and nothing is on the way.'), trouble ? 'Try again' : 'Update'];
  if (trouble) return ['Couldn’t check for updates', trouble, 'Try again'];
  return ['godl ' + state.info.version + ' is up to date', looked ? 'Checked ' + ago(looked) : '', 'Check now'];
}
function renderUpdate() {
  if (!update || !state.info) return;
  const [what, more, does] = updateText(), { step, auto, allowed, silent } = update;
  // Outside of the settings only if it's up to the user.
  const tell = update.ask && step !== 'looking' && step !== 'none';
  page.classList.toggle('told', tell);
  for (const n of document.querySelectorAll('.news')) {
    n.hidden = n.id !== 'card-updates' && !tell;
    const line = n.querySelector('.line:last-child'), go = line.lastChild;
    line.querySelector('span').textContent = what;
    line.querySelector('small').textContent = more;
    go.textContent = does || '';
    go.hidden = !does;
    go.onclick = update.here ? () => actOnUpdate(step) : step === 'none' ? () => tellApp('look') : window.godlUpdate;
  }
  $('s-update-line').hidden = !!update.here;
  $('s-update').checked = auto;
  $('s-update-says').textContent = silent ? 'Over Wi-Fi, once you’ve left it and nothing is on the way.' : 'It gets them over Wi-Fi, then Android asks you.';
  $('s-allow').hidden = allowed || !auto;
}
window.godlVersion = (now) => { update = now; renderUpdate(); };
window.godlUpdate = fromApp(async () => { if (await mayInstall()) tellApp('install'); });
$('s-update').addEventListener('change', (e) => tellApp(e.target.checked ? 'on' : 'off'));
$('s-allow').addEventListener('click', async () => { if (await mayInstall()) tellApp('allow'); });

let updateTimer = null, updateGone = false;
async function askUpdate(action) {
  clearTimeout(updateTimer);
  const before = update && update.step;
  try {
    const now = await (action ? api('POST', 'api/update', { action }) : api('GET', 'api/update'));
    if (before === 'installing' && now.step !== 'installing' && !now.trouble) updateGone = true;
    update = Object.assign(now, { here: true, ask: true, allowed: true });
  } catch (err) {
    // While the new one takes over, nobody answers.
    if (before === 'installing') updateGone = true;
    else if (action) toast(err.message, true);
  }
  if (updateGone) {
    // This page is the old one's.
    const now = await api('GET', 'api/state').catch(() => null);
    if (now) { location.reload(); return; }
  }
  renderUpdate();
  if (update && (update.step === 'looking' || update.step === 'installing')) updateTimer = setTimeout(askUpdate, 1500);
}
function actOnUpdate(step) {
  if (step === 'out' && !update.can) window.open(RELEASES, '_blank', 'noopener');
  else askUpdate(step === 'out' ? 'install' : 'look');
}
onStart.push((info) => { if (info.updates) askUpdate(); });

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
  last: {},
};

function openDetail(id) {
  const was = D.id;
  movePanel(!!id, was);
  if (id === was) return;
  Object.assign(D, { id, data: null, final: '', choice: null, last: {} });
  D.picks.clear();
  for (const [key, row] of state.rows) showSelected(row, key);
  if (!id) {
    const row = state.rows.get(was);
    if (row) row.link.focus({ preventScroll: true });
    drawVessel();
    return;
  }
  $('detail').scrollTop = 0;
  $('d-files').replaceChildren();
  renderDetail();
  loadDetail();
  $('d-name').focus({ preventScroll: true });
}
$('d-back').addEventListener('click', () => goUp());
$('d-close').addEventListener('click', () => goUp());
$('d-lost').querySelector('button').addEventListener('click', () => goUp());

const act = (label, name, onclick) => el('button', { type: 'button', class: 'act gl', onclick }, icon(name), label);

function renderDetail() {
  const j = state.jobs.get(D.id);
  // Gone from the list, or it never was there.
  const lost = !j && state.loaded && !!D.id;
  set(D, 'lost', lost, (v) => {
    $('detail').classList.toggle('lost', v);
    $('d-lost').hidden = !v;
    if (v) { $('d-name').textContent = 'Not here any more'; $('d-kind').textContent = ''; }
  });
  if (!j) return;
  const id = j.id, now = () => state.jobs.get(id), kind = jobKind(j);
  if (j.fresh) seen(j);
  set(D, 'name', jobName(j), (v) => ($('d-name').textContent = v));
  set(D, 'kind', joined([kind === 'folder' || (j.type === 'torrent' && kind !== 'torrent' && !ready(j)) ? KIND_WORD[j.type === 'torrent' ? 'torrent' : 'folder'] : KIND_WORD[kind], sizeIs(j)]), (v) => ($('d-kind').textContent = v));

  // How much of it is there: as a number the water rises in, or as what it
  // is once there's no number to tell.
  const going = !over(j) && j.status !== 'seeding';
  const number = going && (j.total > 0 || j.status === 'active');
  set(D, 'vessel', number ? '' : kind, (v) => {
    $('d-num').style.display = $('d-wet').style.display = v ? 'none' : '';
    $('d-front').style.display = v ? '' : 'none';
    $('d-pic').hidden = !v;
    if (v) $('d-pic').replaceChildren(tile(v));
  });
  if (number) {
    const [n, unit] = j.total > 0 ? [parseInt(percent(j.done, j.total), 10), '%'] : sized(j.done);
    set(D, 'number', n + ' ' + unit, () => {
      for (const t of [$('d-num'), $('d-wet')]) {
        t.children[0].textContent = n;
        t.children[1].textContent = unit;
      }
      sizeVessel();
    });
  }
  // What's here floats in it.
  Object.assign(vessel, { part: !number || j.total <= 0 ? null : j.done / j.total, calm: number ? j.status !== 'active' : !ready(j) });
  if (!vessel.timer) drawVessel();

  const here = j.done > 0 && going && !j.torbox_only ? (j.total > 0 ? bytes(j.done) + ' here' : 'So far') : '';
  const line = {
    active: joined([busy(j) || here || 'Starting…', !busy(j) && j.speed > 0 && rate(j.speed), !busy(j) && j.eta >= 0 && left(j.eta)]),
    queued: joined([here, whyWaits(j)]),
    paused: joined([here, j.held ? 'Paused with ' + (j.from || 'its channel') : 'Paused', j.torbox_only && 'TorBox goes on by itself']),
    failed: joined([here, 'Failed']),
    canceled: 'Canceled',
    completed: j.torbox_only ? joined(['In your TorBox account', ago(j.ended || j.created)]) : unseen(j) ? unseenLine(j) : joined(['It’s here', ago(j.ended || j.created), j.note]),
    seeding: joined(['It’s here', j.upload > 0 ? 'uploading ' + rate(j.upload) : 'uploading', 'ratio ' + (j.ratio || 0).toFixed(2)]),
  }[j.status];
  set(D, 'line', line, (v) => ($('d-line').textContent = v));
  set(D, 'error', j.status === 'failed' ? whyFailed(j) : '', (v) => { $('d-error').textContent = v; $('d-error').hidden = !v; });

  const step = nextStep(j), opens = phoneFile(j), shares = phoneFiles(j).length > 0, plays = playable(j, D.data && D.data.files), saves = elsewhere() && isHere(j);
  set(D, 'acts', [j.status, step && step.join(), opens, shares, plays, saves, unseen(j) > 0, mine.list.length > 0].join('|'), () => {
    const acts = [];
    if (plays) acts.push(act(unseen(j) ? 'Go on' : kind === 'note' ? 'Play' : ready(j) ? 'Watch' : 'Watch now', 'play', () => play(now())));
    if (saves) { const b = act('Save to device', 'download', () => saveHere(id)); b.title = 'Save it on this device'; acts.push(b); }
    if (opens) acts.push(act('Open', 'open', () => openFile(phoneFile(now()))));
    if (shares) acts.push(act('Share', 'share', () => shareFiles(phoneFiles(now()))));
    if (step && j.status !== 'canceled') acts.push(act(step[1], step[2] === 'play' && plays ? 'download' : step[2], () => jobAction([id], step[0])));
    if (j.status === 'canceled' || (j.status === 'completed' && !j.torbox_only && acts.length < 2)) acts.push(act('Download again', 'retry', () => jobAction([id], 'retry')));
    if (mine.list.length && sendable(j)) { const b = act('Send', 'send', () => sendJob(now())); b.classList.add('to-device'); acts.push(b); }
    acts.push(act('Remove', 'trash', () => jobAction([id], 'remove')));
    $('d-acts').replaceChildren(...acts);
  });
  set(D, 'facts', [j.source, j.output, j.via, j.type, j.torbox_only].join('\n'), () => {
    // Where godl keeps a .torrent it was handed is of no interest.
    const given = j.type === 'torrent' && /[\\/]uploads[\\/][0-9a-f]{8}-([^\\/]+)$/.exec(j.source);
    const web = WEB.test(j.source) || /^magnet:/i.test(j.source);
    const fact = (name, value, more) => el('div', {}, el('div', {}, el('dt', { text: name }), el('dd', { text: value })), more);
    $('d-facts').replaceChildren(
      fact(j.type === 'webdav' ? 'On the server' : j.via === 'torbox' && !j.torbox_only ? 'From, by way of TorBox' : 'From', given ? given[1] : web ? j.source.replace(WEB, '').replace(/^www\./, '') : j.source, web ? copyButton(() => j.source, 'Copy the link') : null),
      j.torbox_only ? '' : fact('Saved to', onIphone() && j.output ? shownDir(j.output) + ', in the Files app' : j.output || '—', j.output && !onIphone() ? copyButton(() => j.output, 'Copy where it is') : null),
      fact('Added', new Date(j.created * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })));
  });
  onDetail.forEach((hear) => hear(j));
  if (D.data) renderFiles();
}
function copyButton(what, label) {
  const b = round(label, 'copy', async () => {
    if (!await copyText(what())) return;
    setIcon(b.firstChild, 'check');
    setTimeout(() => setIcon(b.firstChild, 'copy'), 1800);
  });
  return b;
}

$('d-more').addEventListener('click', () => {
  const j = state.jobs.get(D.id);
  if (!j) return;
  const id = j.id, to = (action) => () => jobAction([id], action), web = WEB.test(j.source) || /^magnet:/i.test(j.source);
  openMenu($('d-more'), [
    j.status === 'queued' && { text: 'Pause', icon: 'pause', do: to('pause') },
    web && { text: 'Copy the link', icon: 'copy', now: true, do: async () => { if (await copyText(j.source)) toast('Link copied'); } },
    j.sponsors && { text: 'Find sponsor parts', icon: 'search', do: () => findSponsors(id) },
    j.torbox_only && { text: 'Download here', icon: 'download', do: to('download-here') },
    j.status === 'completed' && !j.torbox_only && { text: 'Download again', icon: 'retry', do: to('retry') },
    !j.torbox_only && (j.status === 'active' || j.status === 'paused' || (j.status === 'failed' && resumable(j))) ? { text: 'Start over', icon: 'retry', do: to('retry') } : null,
    !over(j) && j.status !== 'seeding' && { text: 'Cancel', icon: 'stop', do: to('cancel') },
    { text: 'Select', icon: 'select', do: async () => { if (!beside.matches) goUp(); setTimeout(() => selectJob(id, true), 50); } },
    { text: 'Remove', icon: 'trash', bad: true, do: to('remove') },
  ].filter(Boolean));
});

async function loadDetail() {
  const id = D.id, j = state.jobs.get(id);
  if (!id || !j || D.choice) return;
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

// ---------- the water in it ----------
//
// It stands as high as the download has got. The number is there twice, the
// second time in white and only where it's under water.

const vessel = { part: 0, calm: true, level: null, high: 0, timer: 0, last: 0, w: 0, h: 0 };

function drawVessel(now = performance.now()) {
  vessel.timer = 0;
  const box = $('d-water');
  if (!D.id || $('detail').hidden) { vessel.level = null; return; }
  // As quickly on any screen, whatever it draws in a second.
  const gone = Math.min(100, Math.max(0, now - vessel.last)), near = (ms) => 1 - Math.exp(-gone / ms);
  vessel.last = now;
  const still = vessel.calm || lessMotion.matches || document.hidden;
  if (vessel.h !== box.clientHeight || vessel.w !== box.clientWidth) {
    Object.assign(vessel, { w: box.clientWidth, h: box.clientHeight, level: null });
    sizeVessel();
  }
  const { w, h } = vessel, big = h > 240;
  // Without a size it's half full.
  const part = vessel.part === null ? 0.45 : vessel.part;
  const to = big ? h - 22 - part * (h - 154) : h - 34 - part * (h - 74);
  if (vessel.level === null) vessel.level = to;
  vessel.level += (to - vessel.level) * (lessMotion.matches ? 1 : near(730));
  vessel.high += ((still ? 0.12 : big ? 1 : 0.7) - vessel.high) * (vessel.high ? near(880) : 1);
  const t = now * 0.034, up = vessel.high;
  let d = '';
  for (let x = -4; x <= w + 8; x += 8) {
    const u = x + t;
    d += (d ? 'L' : 'M') + x + ' ' + (vessel.level + up * (6.5 * Math.sin(u / 44) + 3.5 * Math.sin(u / 23 + 1.3) + 2 * Math.sin(u / 90))).toFixed(1);
  }
  $('d-top').setAttribute('d', d);
  d += 'V' + (h + 4) + 'H-4Z';
  $('d-near').setAttribute('d', d);
  $('d-clip').setAttribute('d', d);
  $('d-over').setAttribute('d', d);
  const settled = Math.abs(to - vessel.level) < 0.3 && (!still || Math.abs(vessel.high - 0.12) < 0.02);
  if (still && (settled || lessMotion.matches)) return;
  vessel.timer = requestAnimationFrame(drawVessel);
}
function sizeVessel() {
  const { w, h } = vessel, big = h > 240;
  if (!w) return;
  for (const t of [$('d-num'), $('d-wet')]) {
    // As large as it goes: a digit is some 0.62 of it wide, the unit half
    // as large.
    const n = t.children[0].textContent, unit = t.children[1].textContent;
    const wide = n.length * 0.62 + (unit === '%' ? 0.41 : 0.1 + unit.length * 0.28);
    const size = Math.min(big ? 196 : 136, (w * 0.86) / wide);
    t.setAttribute('x', w / 2);
    t.setAttribute('y', big ? h * 0.73 : h * 0.77);
    t.style.fontSize = size + 'px';
    t.style.letterSpacing = -size * 0.045 + 'px';
    t.children[1].style.fontSize = size * 0.45 + 'px';
    t.children[1].setAttribute('dx', size * 0.06);
  }
}

// ---------- lists of files ----------

function commonFolder(paths) {
  let dir = paths[0].slice(0, paths[0].lastIndexOf('/') + 1);
  for (const p of paths) while (!p.startsWith(dir)) dir = dir.slice(0, dir.lastIndexOf('/', dir.length - 2) + 1);
  return dir;
}

function fileText(f, off) {
  if (!(f.length > 0)) return f.done > 0 ? bytes(f.done) + ' so far' : '';
  if (off) return 'Left out · ' + bytes(f.length);
  return f.done > 0 && f.done < f.length ? percent(f.done, f.length) + ' of ' + bytes(f.length) : bytes(f.length);
}

// Files with how far each has got, and with something to tick if `choose`
// is given, which hears of every one that's changed, or opened by `open`.
// Torrents hold them in any order; by name they can be found. Updated in
// place: there can be thousands, asked for every two seconds.
function fileList(choose, open, sign) {
  const where = el('p', { class: 'f-in' }), ul = el('ul', { class: 'files' });
  let rows = [], files = [], order = [], paths = [], anchor = null, dir = '', shown = null;
  const more = growing('li', () => shown && list.show(...shown));
  const make = (f, i) => {
    const rest = f.path.slice(dir.length), cut = rest.lastIndexOf('/') + 1;
    const name = el('b', {}, cut ? el('em', { text: rest.slice(0, cut) }) : null, rest.slice(cut));
    const text = el('small'), bar = el('div', { class: 'prog', 'aria-hidden': 'true', hidden: true }, el('i'));
    const box = choose ? el('input', { type: 'checkbox' }) : null;
    if (box) {
      box.addEventListener('click', () => {
        setRange(files.map((_, k) => k), anchor, i, box.checked, (k, v) => choose(files[k], v));
        anchor = i;
        shiftHeld = false;
        choose(null);
      });
    }
    const what = el('div', {}, name, text, bar);
    const inner = open ? el('button', { type: 'button', onclick: () => open(files[i]) }, what, icon(sign))
      : box ? el('label', {}, box, tick(), what) : el('div', {}, what);
    return { li: el('li', { class: 'file' }, inner), box, text, bar, last: {} };
  };
  const list = {
    nodes: [where, ul],
    show(all, on) {
      shown = [all, on];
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
        const f = files[i], wanted = !on || on(f), off = !wanted || (!on && !!f.skipped);
        const part = !off && f.length > 0 ? (f.done || 0) / f.length : 0;
        set(row, 'text', fileText(f, off), (v) => (row.text.textContent = v));
        set(row, 'part', part > 0 && part < 1 ? part.toFixed(4) : '', (v) => { row.bar.hidden = !v; row.bar.firstChild.style.transform = 'scaleX(' + v + ')'; });
        set(row, 'off', off, (v) => row.li.classList.toggle('off', v));
        if (row.box) row.box.checked = wanted;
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
  const known = files.length === 1 && base(files[0].path) === jobName(j) && !j.missing, note = (D.choice || D.data).note;
  box.hidden = !choosing && !others && (known || (!files.length && (!note || j.type !== 'torrent')));
  const wants = (f) => (D.picks.has(f.index) ? D.picks.get(f.index) : !f.skipped);
  const want = (f, v) => { if (v === !f.skipped) D.picks.delete(f.index); else D.picks.set(f.index, v); };
  // Changes that have taken effect since aren't changes any more.
  if (live) files.forEach((f) => { if (D.picks.has(f.index)) want(f, D.picks.get(f.index)); });

  // Built once for each of these, then only filled in.
  const opens = !choosing && inApp() && j.status === 'completed', saves = !choosing && !j.unpacked && elsewhere() && isHere(j);
  const kind = [D.id, choosing, !!D.choice, others, opens, saves].join();
  if (box.dataset.kind !== kind || !box.children.length) {
    box.dataset.kind = kind;
    const list = fileList(choosing ? (f, v) => (f ? want(f, v) : renderFiles()) : null, opens ? (f) => openFile(j.output + '/' + f.path) : saves ? (f) => saveHere(j.id, f.path) : null, saves ? 'download' : 'open');
    const all = (v) => () => { D.view.files.forEach((f) => D.view.want(f, v)); renderFiles(); };
    const sum = el('strong');
    const head = el('div', { class: 'f-head' }, sum,
      choosing ? button('All', '', all(true), 'quiet') : null,
      choosing ? button('None', '', all(false), 'quiet') : null,
      others ? button('Choose files', '', startChoosing, 'quiet') : null);
    const about = el('p', { class: 'hint' }), text = el('p'), msg = el('p', { class: 'msg', role: 'status' });
    const apply = button('', '', applyChoice, 'cta');
    const bar = el('div', { class: 'f-apply' }, text, msg, el('div', { class: 'acts' }, button(D.choice ? 'Cancel' : 'Undo', '', stopChoosing), apply));
    D.view = { list, sum, about, text, msg, apply, bar };
    box.replaceChildren(head, about, ...list.nodes, bar);
  }
  const v = D.view;
  Object.assign(v, { files, want, wants });
  const chosen = files.filter(wants), done = files.filter((f) => f.length > 0 && f.done >= f.length).length;
  v.sum.textContent = D.choice || !files.length ? 'Files' : joined([count(files.length, 'file'), files.length > 1 && done > 0 && done < files.length && done + ' of them here']);
  v.about.textContent = note || '';
  v.bar.hidden = !(D.choice ? files.length : D.picks.size);
  v.text.textContent = chosen.length ? count(chosen.length, 'file') + ' of ' + files.length + ', ' + bytes(sizeOf(chosen)) : 'Tick at least one file.';
  v.apply.textContent = D.choice ? 'Download ' + count(chosen.length, 'file') : 'Apply';
  v.apply.disabled = !chosen.length || D.applying;
  v.list.nodes.forEach((n) => (n.hidden = !files.length || (known && !choosing)));
  if (files.length) v.list.show(files, choosing ? wants : null);
}

async function startChoosing() {
  const id = D.id, j = state.jobs.get(id);
  D.picks.clear();
  D.choice = { files: [], note: j.status !== 'active' && j.source.startsWith('magnet:') ? 'Asking other people for the list of files. That can take a minute…' : 'Getting the list of files…' };
  renderFiles();
  let choice;
  try {
    const r = await api('GET', 'api/jobs/' + encodeURIComponent(id) + '/torrent-choice');
    choice = { files: r.files, note: j.torbox_only ? 'What’s ticked is downloaded here. All of it stays in your TorBox account.' : ready(j)
      ? 'This torrent is finished. It starts again to fetch what you add; files already here aren’t downloaded twice.'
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
  url: 'Any file on the web, saved as it is.',
  social: 'Video or sound from YouTube and the many other sites that yt-dlp knows.',
  torrent: 'A magnet link, or a .torrent file or a link to one.',
};
// Sites whose links are to pages with a video, as each site's own Share
// gives them. For others there's the choice.
const VIDEO_SITES = ('youtube.com youtu.be vimeo.com dailymotion.com dai.ly twitch.tv kick.com tiktok.com instagram.com facebook.com fb.watch '
  + 'twitter.com x.com bsky.app reddit.com redd.it pinterest.com pin.it snapchat.com linkedin.com 9gag.com vk.com vkvideo.ru '
  + 'ok.ru weibo.com douyin.com xiaohongshu.com likee.video soundcloud.com bandcamp.com mixcloud.com jiosaavn.com bilibili.com '
  + 'b23.tv nicovideo.jp rumble.com odysee.com bitchute.com streamable.com loom.com ted.com tumblr.com flickr.com imgur.com').split(' ');
function isVideo(link) {
  const [, host, path] = /^https?:\/\/([\w.-]+)([^?#]*)/i.exec(link) || [];
  return !!host && VIDEO_SITES.some((s) => ('.' + host.toLowerCase()).endsWith('.' + s)) && !/\.(jpe?g|png|gif|webp)$/i.test(path);
}
const isTorrent = (s) => /^magnet:|\.torrent([?#]|$)/i.test(s);
// An M3U is either a video in pieces or a list of TV channels. Its address
// says which it most likely is, until its server has.
const playlists = new Map();   // link -> 'video', 'channels', or '' for neither
function guessList(link) {
  const [, path, query] = /^https?:\/\/[^/?#]+([^?#]*)(\?[^#]*)?/i.exec(link) || [];
  return /\.m3u8$/i.test(path) ? 'video' : /\.m3u$/i.test(path) || (/\/get\.php$/i.test(path) && /[?&]type=m3u/i.test(query)) ? 'channels' : '';
}
const listOf = (link) => (playlists.has(link) ? playlists.get(link) : guessList(link));
const kindOf = (link) => (isTorrent(link) ? 'torrent' : isVideo(link) || listOf(link) === 'video' ? 'social' : 'url');
const hostOf = (link) => { const m = /^(?:https?|ftps?|sftp):\/\/(?:[^@/]*@)?(?:www\.)?([^/:?#]+)/i.exec(link); return m ? m[1] : ''; };
// A link to one video that names the list it's in as well.
const inList = (link) => /[?&]list=/.test(link) && (/[?&]v=/.test(link) || /^https?:\/\/(www\.)?youtu\.be\/\w/i.test(link));

// An album's link is to any of its songs, and for all of them. godl goes by
// the same where nobody chose.
const isAlbum = (link) => /[?&]list=OLAK5uy_/.test(link);
const wholeOf = (links) => {
  const all = links.filter(inList), albums = all.filter(isAlbum).length;
  return chosen.whole !== null ? chosen.whole : !albums ? false : albums === all.length ? true : null;
};
const onlyOne = () => (chosen.whole === null ? null : !chosen.whole);

let kind = 'url';
let kindChosen = false;   // by hand; until then the links decide
// One that can't be had on an iPhone, unless the page itself is wanted.
const isUnfit = (link) => onIphone() && !kindChosen && kindOf(link) === 'social';
// One list of channels, which belongs in Watch, unless it's wanted as a file.
const isChannels = (links) => links.length === 1 && !kindChosen && listOf(links[0]) === 'channels';
const chosen = { preset: 'best', pieces: 4, whole: null, folder: '', via: '', start: '', telegram: null };

// .torrent files handed over here. godl has them by now, under names of
// its own making; what's shown is what they were called.
let given = [];   // {name, path}
const newLinks = () => [...given.map((g) => g.path), ...[].concat(...lines($('new-links').value).map(apart))];
const apart = (line) => line.split(/\s+(?=(?:https?|ftps?|sftp):\/\/|magnet:\?)/i);

// The links in what was pasted, dropped or shared: apps like to put a title
// in front of one, and something after it.
function linksIn(text) {
  const start = /(?:https?|ftps?|sftp):\/\/|magnet:\?/i;
  return [].concat(...lines(text).map((line) => apart(line).filter((part) => start.test(part)).map((part) => {
    const link = part.slice(part.search(start));
    return /^m/i.test(link) ? link : link.split(/\s/)[0];
  })));
}
function renderGiven() {
  $('new-given').replaceChildren(...given.map((g) => el('li', {}, icon('torrent'), el('span', { text: g.name }),
    round('Leave out ' + g.name, 'close', () => {
      given = given.filter((x) => x !== g);
      renderGiven();
      linksChanged();
    }))));
}

const field = (id) => $(id).value.trim();
// Options are for the kind of download they're shown with.
function headerFields() {
  return { headers: lines($('new-headers').value), cookie: field('new-cookie'), cookies_file: field('new-cookies-file') };
}

// How a torrent is downloaded is only a question once there's a TorBox
// key. The settings answer it until it's answered here.
function viaChoice() {
  const s = state.info.settings;
  return !s.torbox_key_set ? '' : chosen.via || (s.torbox_default ? 'torbox' : 'p2p');
}

// Says when TorBox already has the torrent, as it's then ready at once.
let cachedSeq = 0;
// Whether the form's torrents are to be in the account and nowhere else.
const onlyTorbox = () => $('new-only').checked && viaChoice() === 'torbox';
$('new-only').addEventListener('change', () => renderNew());
async function checkCached() {
  const [source, more] = newLinks(), note = $('via-says'), seq = ++cachedSeq;
  if (kind !== 'torrent' || viaChoice() !== 'torbox' || !source || more || !isTorrent(source)) { say(note, ''); return; }
  say(note, 'Asking TorBox…');
  try {
    const r = await api('POST', 'api/torbox/cached', { source });
    if (seq !== cachedSeq) return;
    if (r.cached) say(note, 'TorBox already has this one: it’s ready straight away.', 'ok');
    else say(note, 'TorBox doesn’t have this one yet: it fetches it first.');
  } catch { if (seq === cachedSeq) say(note, ''); }
}

// ---------- what a link leads to ----------
//
// Looked up as soon as there's one link, and never in the way: it can be
// downloaded before the answer's here.

const look = { key: '', what: '', seq: 0, of: null, error: '', waiting: false };
let picked = null;   // the one torrent: {source, path, name, files, off}
let pickView = null;

// What was found belongs to the link it was found for: with another in the
// box, it's gone at once.
const lookingAt = (links) => (links.length === 1 ? kind + ' ' + links[0] : '');
function forgetOthers(links) {
  if (look.what === lookingAt(links)) return;
  look.seq++;
  Object.assign(look, { key: '', what: '', of: null, error: '', waiting: false });
  picked = null;
}

async function lookUp() {
  const all = newLinks(), link = all.length === 1 ? all[0] : '';
  // Not yet known to be what its address says.
  const unsure = !kindChosen && !playlists.has(link) && !!guessList(link), body = { type: kind, links: [withLogin(link)], auto: unsure, ...(kind === 'torrent' ? {} : headerFields()) };
  if (kind === 'social') Object.assign(body, { cookies_from_browser: field('new-browser'), single: onlyOne() });
  const can = (isUnfit(link) && !unsure) || rangeIn(link) ? false : kind === 'torrent' ? isTorrent(link) : /^(https?|ftps?|sftp):\/\/[^/]+/i.test(link);
  const key = can ? JSON.stringify(body) : '';
  if (key === look.key) return;
  const seq = ++look.seq;
  Object.assign(look, { key, what: key && lookingAt(all), of: null, error: '', waiting: !!key });
  picked = null;
  renderNew();
  if (!key) return;
  try {
    if (kind === 'torrent') {
      const r = await api('POST', 'api/torrent/files', { source: link });
      if (seq !== look.seq) return;
      picked = { source: link, path: r.source, name: r.name, files: r.files, off: new Set() };
      look.of = { name: r.name };
    } else {
      const r = await api('POST', 'api/preview', body);
      if (seq !== look.seq) return;
      if (unsure || r.playlist) playlists.set(link, r.playlist || '');
      if (r.playlist === 'channels') say($('new-msg'), '');
      if (!kindChosen && kindOf(link) !== kind) {
        kind = kindOf(link);
        look.what = lookingAt(all);
      }
      // Of a video there's more to be known.
      if (kind === 'social' && r.sizes === undefined) { lookUp(); return; }
      look.of = r;
    }
  } catch (err) {
    if (seq !== look.seq) return;
    look.error = err.message;
  }
  look.waiting = false;
  renderNew();
}

const lengthIs = (s) => {
  s = Math.round(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h ? h + ' h' + (m ? ' ' + m + ' min' : '') : m ? m + ' min' + (s % 60 ? ' ' + (s % 60) + ' s' : '') : s + ' s';
};
const LINES = { 4320: '8K', 2160: '4K' };
const QUALITY = { best: 'Best', '1080p': '1080p', '720p': '720p', '480p': '480p', worst: 'Smallest', audio: 'Sound only' };

function renderLook() {
  const box = $('look'), { of, error, waiting, key } = look, link = newLinks()[0] || '';
  box.hidden = !key;
  if (!key) { $('look-pic').replaceChildren(); return; }
  box.classList.toggle('busy', waiting && kind === 'social');
  let what = kind === 'social' ? 'film' : kind === 'torrent' ? 'torrent' : 'file', name = '', about = '';
  if (isChannels(newLinks())) {
    what = 'film';
    name = 'A list of TV channels';
    about = hostOf(link);
  } else if (waiting) {
    name = hostOf(link) || 'This torrent';
    about = kind === 'torrent' && link.startsWith('magnet:') ? 'Asking other people what’s in it. That can take a minute, and you can start without it.' : 'Having a look…';
  } else if (error) {
    what = 'file';
    name = kind === 'torrent' ? 'Couldn’t list its files' : 'Couldn’t look it up';
    about = error;
  } else if (kind === 'torrent') {
    name = of.name;
    about = joined(['Torrent', bytes(sizeOf(picked.files)), picked.files.length > 1 && count(picked.files.length, 'file')]);
  } else if (kind === 'url') {
    name = of.name;
    what = of.folder ? 'folder' : typeOf(name) || 'file';
    about = (of.login || of.new_key) && sentence({ message: of.login || of.new_key }) || (of.folder && joined([KIND_WORD.folder, bytes(of.size), count(of.folder.length, 'file'), hostOf(link)])) || (of.page ? 'This is a web page, not a file. ' + (onIphone() ? 'The iPhone app can’t get a video out of one yet.' : 'If there’s a video in it, choose Video.') : joined([KIND_WORD[what], of.size >= 0 ? bytes(of.size) : 'size not known', hostOf(link)]));
  } else {
    name = of.name || hostOf(link);
    about = joined([of.live && 'Live now', of.count > 1 ? count(of.count, chosen.preset === 'audio' ? 'song' : 'video') : of.duration > 0 && lengthIs(of.duration), hostOf(link)]);
  }
  $('look-name').textContent = name;
  $('look-about').textContent = about;
  const pic = of && of.picture;
  $('look-pic').replaceChildren(...(waiting && kind === 'social' ? [] : [pic ? el('img', { src: pic, alt: '' }) : tile(what)]));
}

// ---------- the form ----------

function renderPick() {
  const box = $('torrent-pick'), some = kind === 'torrent' && picked && picked.files.length > 1;
  box.hidden = !some;
  if (!some) return null;
  if (!pickView || pickView.of !== picked) {
    const p = picked, all = (v) => () => { p.files.forEach((f) => (v ? p.off.delete(f.index) : p.off.add(f.index))); renderNew(); };
    const list = fileList((f, v) => { if (!f) renderNew(); else if (v) p.off.delete(f.index); else p.off.add(f.index); });
    pickView = { of: p, list, sum: el('strong') };
    box.replaceChildren(el('div', { class: 'f-head' }, pickView.sum, button('All', '', all(true), 'quiet'), button('None', '', all(false), 'quiet')), ...list.nodes);
  }
  const on = picked.files.filter((f) => !picked.off.has(f.index));
  pickView.sum.textContent = on.length + ' of ' + count(picked.files.length, 'file');
  pickView.list.show(picked.files, (f) => !picked.off.has(f.index));
  return on;
}

// Everything in the form that depends on what's in it.
function renderNew() {
  const links = newLinks(), one = links.length === 1, kinds = links.map(kindOf), of = look.of;
  const unfit = links.filter(isUnfit).length;
  const mixed = !kindChosen && new Set(kinds).size > 1, some = links.length > 0 || kindChosen, channels = isChannels(links);
  document.querySelectorAll('#new-kind button').forEach((b) => b.setAttribute('aria-checked', String(!mixed && !channels && b.dataset.kind === kind)));
  const drop = $('new-kind').firstElementChild;
  drop.style.transform = 'translateX(' + Object.keys(KINDS).filter((k) => k !== 'social' || !onIphone()).indexOf(kind) * 100 + '%)';
  drop.style.opacity = mixed || channels ? 0 : 1;
  const area = $('new-links');
  area.rows = Math.min(6, Math.max(1, area.value.split('\n').length));
  area.style.height = area.rows * 28 + 'px';
  $('links-label').textContent = links.length > 1 ? links.length + ' links' : 'Link';
  $('torrent-open').hidden = links.length > given.length && kind !== 'torrent';
  const n = (k) => kinds.filter((x) => x === k).length;
  $('new-hint').textContent = mixed ? joined([n('url') && count(n('url'), 'file'), n('social') && count(n('social'), 'video'), n('torrent') && count(n('torrent'), 'torrent')]) + '. ' + (unfit ? NO_VIDEOS : 'Each is fetched its own way.')
    : unfit ? NO_VIDEOS
    : channels ? 'To keep the list itself, choose File.'
    : links.length > 1 && kind === 'torrent' && onlyTorbox() ? '' : links.length > 1 && kind === 'torrent' ? 'Each of these downloads all its files. Add them one at a time to choose.'
      : links.length ? '' : KINDS[kind];
  renderLook();

  const many = links.length > 1;
  $('f-list').hidden = !(links.some(inList) && (kind === 'social' || (mixed && n('social'))));
  $('f-list').querySelector('legend').textContent = many ? 'Links to a video in a list' : 'This link is to a video in a list';
  // What the video doesn't have isn't offered.
  const lines = (of && kind === 'social' && of.lines) || 0;
  const have = state.info.presets.map((p) => p.name).filter((p) => !lines || p === 'worst' || !(parseInt(p, 10) >= lines));
  if (!have.includes(chosen.preset)) chosen.preset = 'best';
  $('f-quality').hidden = onIphone() || (!(some && kind === 'social') && !(mixed && n('social')));
  choices($('qualities'), have.map((p) => [p, p === 'best' && lines ? 'Best · ' + (LINES[lines] || lines + 'p') : QUALITY[p] || p]), chosen.preset, (v) => { chosen.preset = v; renderNew(); });
  choices($('lists'), [[false, many ? 'Only the videos' : 'Only this video'], [true, many ? 'The whole lists' : 'The whole list']], wholeOf(links), (v) => { chosen.whole = v; renderNew(); lookUp(); });
  choices($('pieces'), [1, 4, 8, 16].map((v) => [v, String(v)]), chosen.pieces, (v) => { chosen.pieces = v; renderNew(); });
  $('f-pieces').hidden = !(some && kind === 'url' && !mixed) || !!(of && of.page) || unfit > 0 || channels;
  $('f-start').hidden = channels;
  $('f-via').hidden = !(kind === 'torrent' || (mixed && n('torrent'))) || !viaChoice();
  choices($('vias'), [['torbox', 'TorBox'], ['p2p', 'Directly']], viaChoice(), (v) => { chosen.via = v; renderNew(); checkCached(); });
  $('only-torbox').hidden = viaChoice() !== 'torbox';
  $('only-torbox').querySelector('b').firstChild.data = 'Only store ' + (n('torrent') > 1 ? 'them' : 'it') + ' in TorBox';
  // Then there's no folder, and nothing to choose.
  const only = kind === 'torrent' && !mixed && onlyTorbox();
  $('new-folder').parentNode.hidden = channels || only;
  // TorBox torrents aren't seeded from here.
  const seeds = viaChoice() !== 'torbox';
  document.querySelectorAll('#adv .field').forEach((f) => {
    const c = f.classList, all = !/kind-/.test(f.className);
    f.hidden = !all && (mixed || !c.contains('kind-' + kind) || (c.contains('seeds') && !seeds));
  });
  const set = [...document.querySelectorAll('#adv .field:not([hidden]) input, #adv .field:not([hidden]) textarea')].filter((f) => f.value.trim()).length;
  $('adv-says').textContent = set ? set + ' set' : mixed ? 'Speed' : { url: 'Speed, checksum', social: 'Speed, sign-in, format', torrent: seeds ? 'Speed, uploading' : 'Speed' }[kind];
  $('new-folder-name').textContent = chosen.folder || !state.info.settings.sort ? folderName(chosen.folder) : newSorted(of, mixed);

  const on = only ? null : renderPick();
  if (only) $('torrent-pick').hidden = true;
  let size = 0;
  if (one && of) size = kind === 'url' ? of.size : kind === 'social' ? of.sizes[chosen.preset] : on ? sizeOf(on) : sizeOf(picked.files);
  const own = ownCount(links);
  if (own) size = own.size;
  const what = own ? ' ' + own.what : links.length > 1 ? ' ' + count(links.length - unfit || links.length, 'link') : one && of && of.count > 1 ? ' ' + count(of.count, chosen.preset === 'audio' ? 'song' : 'video') : on && on.length < picked.files.length ? ' ' + count(on.length, 'file') : '';
  // Hours that begin in the day aren't tonight's.
  const start = chosen.start || usualStart(), evening = !state.info.settings.hours_on || state.info.settings.hours_from >= 17 * 60;
  choices($('starts'), [['now', 'Now'], ...(inApp() ? [['wifi', 'On Wi-Fi']] : []), ['tonight', evening ? 'Tonight' : 'At ' + clockTime(startTime('tonight'))], ['time', 'Pick a time']], start, (v) => { chosen.start = v; renderNew(); if (v === 'time') $('start-at').focus(); });
  $('start-pick').hidden = start !== 'time';
  const at = startTime(start), says = at && (at.toDateString() === new Date().toDateString() ? '' : at.toLocaleDateString([], { weekday: 'long' }) + ' ') + 'at ' + clockTime(at);
  $('start-says').textContent = {
    now: chosen.start && inApp() ? 'It starts right away, also on mobile data.' : chosen.start && usualStart() !== 'now' ? 'It starts right away.' : '',
    wifi: 'It starts as soon as you’re on Wi-Fi.',
    tonight: 'It starts ' + says + (state.info.settings.hours_on ? ', when your set times begin.' : '.'),
    time: at ? 'It starts ' + says + '.' : 'Choose the day and the time.',
  }[start];
  // By then iOS may have stopped it.
  if (onIphone() && start === 'wifi') $('start-says').textContent = 'It starts once you’re on Wi-Fi, while godl is open.';
  if (onIphone() && at) $('start-says').textContent = 'It starts ' + says + ' if godl is open then, or else the next time you open it.';
  $('new-does').textContent = (only ? 'Store in TorBox' : 'Download') + ({ wifi: ' on Wi-Fi', tonight: evening ? ' tonight' : ' at ' + clockTime(startTime('tonight')), time: at ? ' ' + says : ' later' }[start] || '') + what + (size > 0 && start !== 'time' ? ' · ' + bytes(size) : '');
  if (channels) $('new-does').textContent = 'Add its channels to Watch';
  $('new-submit').disabled = (!!on && !on.length) || (!!own && own.none) || (unfit > 0 && unfit === links.length);
  $('new-watch').hidden = !(kind === 'social' && one && !(of && of.count > 1));
  onNew.forEach((hear) => hear());
}

document.querySelectorAll('#new-kind button').forEach((b) => b.addEventListener('click', () => {
  kindChosen = true;
  kind = b.dataset.kind;
  linksChanged();
}));
$('new-kind').addEventListener('keydown', (e) => {
  const all = [...$('new-kind').querySelectorAll('button')].filter((b) => !b.hidden), i = all.indexOf(e.target), way = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
  if (i < 0 || !way) return;
  const to = all[(i + way + all.length) % all.length];
  to.focus();
  to.click();
});

let linksTimer = null;
function linksChanged() {
  const links = newLinks();
  if (!links.length) kindChosen = kindChosen && !$('view-new').hidden && document.activeElement !== $('new-links');
  if (!kindChosen && links.length) {
    const kinds = new Set(links.map(kindOf));
    kind = kinds.size === 1 && !isUnfit(links[0]) ? kindOf(links[0]) : 'url';
  }
  say($('new-msg'), '');
  forgetOthers(links);
  renderNew();
  // Typing and pasting settle first.
  clearTimeout(linksTimer);
  linksTimer = setTimeout(() => { lookUp(); checkCached(); }, 450);
}
$('new-links').addEventListener('input', linksChanged);
// In a box for one link, Enter is for being done with it.
$('new-links').addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' || e.shiftKey || lines(e.target.value).length !== 1) return;
  e.preventDefault();
  $('new-form').requestSubmit ? $('new-form').requestSubmit() : $('new-submit').click();
});
$('adv').addEventListener('input', () => { clearTimeout(linksTimer); linksTimer = setTimeout(() => { renderNew(); lookUp(); }, 700); });

// Without a choice, when it starts is up to the settings.
function usualStart() {
  const s = state.info.settings, now = new Date().getHours() * 60 + new Date().getMinutes();
  const { hours_from: a, hours_to: b } = s;
  if (s.hours_on && !(a < b ? now >= a && now < b : now >= a || now < b)) return 'tonight';
  return s.wifi_only && inApp() ? 'wifi' : 'now';
}
// The time that goes with it, if there is one: tonight is when the hours
// set begin, or else 11 PM.
function startTime(start) {
  if (start === 'time') return $('start-at').value ? new Date($('start-at').value) : null;
  if (start !== 'tonight') return null;
  const s = state.info.settings, at = new Date();
  at.setHours(0, s.hours_on ? s.hours_from : 23 * 60, 0, 0);
  if (at <= new Date()) at.setDate(at.getDate() + 1);
  return at;
}
$('start-at').addEventListener('input', () => renderNew());

function openNew() {
  if (window.matchMedia('(hover: hover)').matches) $('new-links').focus();
  renderNew();
}
$('new-close').addEventListener('click', goBack);

// Puts links into the form, leaving what's there.
function takeLinks(text) {
  const box = $('new-links'), have = lines(box.value), found = linksIn(text);
  if (!newLinks().length) kindChosen = false;
  box.value = [...have, ...(found.length ? found : lines(text)).filter((l) => !have.includes(l))].join('\n');
  go('#new');
  linksChanged();
}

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
document.querySelectorAll('.torrent-file').forEach((input) => input.addEventListener('change', async () => {
  for (const f of [...input.files]) await takeTorrent(f);
  input.value = '';
}));

async function paste() {
  if (inApp()) { location.href = 'godl-paste:'; return; }
  try {
    const text = await navigator.clipboard.readText();
    if (text.trim()) takeLinks(text); else toast('There’s nothing to paste', true);
  } catch {
    go('#new');
    $('new-links').focus();
    toast('The browser didn’t allow that. Paste into the box instead.', true);
  }
}
$('paste').addEventListener('click', paste);
$('start-paste').addEventListener('click', () => { if ($('paste').hidden) { go('#new'); $('new-links').focus(); } else paste(); });

// Links and .torrent files can be pasted or dropped anywhere on the page.
const typing = (e) => inField(e.target) || !$('player').hidden || asking();
function takeData(data) {
  const torrents = [...data.files].filter((f) => /\.torrent$/i.test(f.name)), links = linksIn(data.getData('text/uri-list') || data.getData('text/plain') || '').join('\n');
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

// ---------- where to ----------

// The Files app of an iPhone has godl's folder under its name, and nobody
// ever sees where that really is. Nor does a phone's own app for files say
// what its storage is called inside.
const shownDir = (path) => {
  const own = state.info.usual_downloads || state.info.downloads;
  if (onIphone() && (path + '/').startsWith(own + '/')) return 'godl' + path.slice(own.length);
  if (state.info.android) return path.replace(/^\/storage\/emulated\/\d+(?=\/|$)/, 'Phone').replace(/^\/storage\/[^/]+/, 'SD card');
  return path;
};
const folderName = (path) => base(shownDir(path || state.info.downloads)) || path || state.info.downloads;
// Where downloads went before, the latest first.
function usedFolders() {
  const used = [];
  for (const id of [...state.order].reverse()) {
    const j = state.jobs.get(id), all = j && j.output;
    if (!all) continue;
    const dir = j.type === 'url' ? all.replace(/[\\/][^\\/]*$/, '') : all;
    if (dir && dir !== state.info.downloads && !used.includes(dir)) used.push(dir);
  }
  return used.slice(0, 4);
}
// Which folder of those by kind a new one would go in, as far as it's known.
function newSorted(of, mixed) {
  const type = mixed ? '' : kind === 'social' ? (chosen.preset === 'audio' ? 'note' : 'film') : typeOf((of && of.name) || (newLinks().length === 1 ? newLinks()[0].replace(/[?#].*/, '') : ''));
  return type && !(type === 'zip' && state.info.settings.unpack) && kind !== 'torrent' ? folderName(kindFolder(type === 'disc' ? '' : type)) : 'By its kind';
}
$('new-folder').addEventListener('click', async () => {
  const dir = await pickFolder('Save to', chosen.folder);
  if (dir !== undefined) chosen.folder = dir;
  renderNew();
});

// ---------- starting it ----------

function newJobs(type, links) {
  // A folder is written with a slash at its end, where a name could be meant.
  const dir = chosen.folder, bare = type === 'url' && dir && !/[\\/]$/.test(dir) && !/\.\w{1,8}$/.test(dir);
  const body = { type, links, auto: !kindChosen, output: bare ? dir + '/' : dir, rate: field('new-rate') };
  const at = startTime(chosen.start);
  Object.assign(body, { now: chosen.start === 'now', wifi: chosen.start === 'wifi', start_at: at ? Math.floor(at / 1000) : 0 });
  if (type === 'social') Object.assign(body, { preset: chosen.preset, single: onlyOne() });
  if (type === 'torrent') Object.assign(body, { via: viaChoice(), torbox_only: onlyTorbox() });
  if (type !== kind) return body;
  const of = links.length === 1 && look.of;
  if (type === 'url') Object.assign(body, { concurrency: chosen.pieces, sha256: field('new-sha') });
  if (type === 'social') Object.assign(body, { format: field('new-format'), cookies_from_browser: field('new-browser') });
  if (type !== 'torrent') Object.assign(body, headerFields(), of && !of.page && !(of.count > 1) ? { title: of.name } : {});
  if (type === 'torrent') {
    if (picked && links.length === 1) {
      body.links = [picked.path];
      if (!body.torbox_only) body.torrent_files = selectionSpec(picked.files.map((f) => !picked.off.has(f.index)));
    }
    if (body.via !== 'torbox') Object.assign(body, { seed_ratio: +$('new-seed-ratio').value || 0, seed_time: field('new-seed-time') });
  }
  onJob.forEach((add) => add(body, links));
  return body;
}
// What hears of downloads this browser has started.
const onStarted = [];
function keepBrowser() {
  prefs.watchCookies = field('new-browser');
  savePrefs();
}

// As the form in Watch does it, with a name of the list's own.
async function addChannels(link) {
  const msg = $('new-msg');
  $('new-submit').disabled = true;
  say(msg, 'Reading the channels…');
  try {
    await api('POST', 'api/tv/lists', { address: link });
    if (newLinks()[0] === link) { $('new-links').value = ''; linksChanged(); }
    tv.lists = '';
    tv.all = null;
    toast('Your channels are here');
    if (here.view === 'new') go('#watch', true);
    else if (here.hash === '#watch') loadTv();
  } catch (err) { say(msg, err.message, 'err'); }
  $('new-submit').disabled = false;
}

$('new-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const links = newLinks(), msg = $('new-msg');
  if (!links.length) { say(msg, 'Paste a link first.', 'err'); $('new-links').focus(); return; }
  if (chosen.start === 'time' && !startTime('time')) { say(msg, 'Choose the day and the time first.', 'err'); $('start-at').focus(); return; }
  if (isChannels(links)) { addChannels(links[0]); return; }
  const sorted = new Map();
  for (const l of links) { const k = kindChosen ? kind : kindOf(l); sorted.set(k, [...(sorted.get(k) || []), l]); }
  $('new-submit').disabled = true;
  say(msg, 'Starting…');
  keepBrowser();
  let started = 0;
  const failed = [], stay = [], stored = sorted.size === 1 && sorted.has('torrent') && onlyTorbox();
  for (const [type, some] of sorted) {
    if (some.some(isUnfit)) { failed.push(NO_VIDEOS); stay.push(...some); continue; }
    try {
      const body = newJobs(type, some);
      onForm.forEach((f) => f(body));
      const r = await api('POST', 'api/jobs', body);
      started += r.started.length;
      onStarted.forEach((hear) => hear(r.started, true));
      for (const f of r.failed) { failed.push(f.error); stay.push(...(some.length === 1 && !r.started.length ? some : [f.source])); }
    } catch (err) { failed.push(err.message); stay.push(...some); }
  }
  $('new-submit').disabled = false;
  // What didn't work stays, to be put right.
  $('new-links').value = stay.filter((l) => !given.some((g) => g.path === l)).join('\n');
  given = given.filter((g) => stay.includes(g.path));
  renderGiven();
  if (failed.length) {
    renderNew();
    say(msg, (started ? count(started, 'download') + ' started. ' + failed.length + ' didn’t: ' : '') + failed[0], 'err');
    return;
  }
  picked = null;
  kindChosen = false;
  kind = 'url';
  $('new-sha').value = '';
  chosen.whole = null;
  $('new-only').checked = false;
  const waits = (chosen.start || usualStart()) !== 'now';
  chosen.start = '';
  chosen.telegram = null;
  $('start-at').value = '';
  linksChanged();
  toast(waits ? (started === 1 ? 'It’s waiting for its time' : started + ' downloads are waiting for their time') : stored ? 'TorBox gets ' + (started === 1 ? 'it' : 'them') : started === 1 ? 'Download started' : started + ' downloads started');
  if (trail[trail.length - 2] === '#downloads') history.back(); else go('#downloads', true);
});

$('new-watch').addEventListener('click', () => {
  const link = newLinks()[0], quality = parseInt(chosen.preset, 10) || (chosen.preset === 'worst' ? 360 : 0);
  keepBrowser();
  openPlayer({ kind: 'link', link, quality, cookies: prefs.watchCookies }, (look.of && look.of.name) || link);
});

// ---------- devices ----------

function renderDevices() {
  const rows = state.info.connections.map((c) => el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'folder', 'aria-hidden': 'true' }, icon('server')),
    el('a', { class: 'x', href: address('remote', c.name) }, el('b', { text: c.name }), el('span', { text: hostOf(c.url) || c.url })), el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next'))));
  rows.push(el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'file', 'aria-hidden': 'true' }, icon('plus')),
    el('button', { type: 'button', class: 'x', onclick: () => { go('#remote'); setTimeout(addServer); } }, el('b', { text: 'Add a server' }), el('span', { text: 'A NAS, Nextcloud or another WebDAV server' }))));
  $('servers').replaceChildren(...rows);
}

// ---------- servers ----------

const ENTRY_SORTS = { name: 'Name', size: 'Size', modified: 'Newest' };
const browse = { conn: null, path: '', entries: null, shown: [], rows: new Map(), selected: new Set(), anchor: null, seq: 0, output: '' };

function openFolder([conn, ...dirs]) {
  const all = state.info.connections, known = all.some((c) => c.name === conn);
  if (!known) {
    // Back where one was last, or to the first.
    browse.conn = null;
    renderServers();
    const to = all.find((c) => c.name === prefs.server) || all[0];
    if (to) setTimeout(() => { if (here.view === 'remote') go(address('remote', to.name), true); });
    return;
  }
  const path = '/' + dirs.map((d) => d + '/').join('');
  if (prefs.server !== conn) { prefs.server = conn; savePrefs(); }
  if (browse.conn === conn && browse.path === path) return;
  Object.assign(browse, { conn, path, entries: null, anchor: null });
  browse.selected.clear();
  endSearch($('browse-find'));
  $('browse-up').hidden = !dirs.length;
  $('browse-name').textContent = dirs.length ? dirs[dirs.length - 1] : conn;
  // Where it is, each part of the way there a link.
  const way = [conn, ...dirs].slice(0, -1).map((d, i, up) => [i ? ' / ' : null, el('a', { href: address('remote', ...up.slice(0, i + 1)), text: d })]);
  const at = all.find((c) => c.name === conn);
  $('crumbs').replaceChildren(...(dirs.length ? [].concat(...way).filter(Boolean) : [joined([hostOf(at.url) || at.url, at.username])]));
  renderServers();
  loadFolder();
}

function renderServers() {
  const all = state.info.connections, adding = !$('conn-form').hidden;
  $('conn-chips').hidden = !all.length;
  $('conn-chips').replaceChildren(...all.map((c) => el('a', {
    class: 'chip gl', href: address('remote', c.name), 'aria-current': c.name === browse.conn ? 'true' : null,
  }, c.name === browse.conn ? icon('server') : null, c.name)));
  $('conn-empty').hidden = all.length > 0 || adding;
  $('browser').hidden = !browse.conn || adding;
  renderHead();
}

async function removeConnection(name) {
  if (!await ask('Remove the server “' + name + '”?', 'Its address and password are forgotten. Nothing on it is touched.', [['Remove', true, 'cta']])) return;
  try {
    state.info.connections = await api('DELETE', 'api/connections/' + encodeURIComponent(name));
    browse.conn = null;
    if (here.at.length) go('#remote', true); else openFolder([]);
    toast('Removed');
  } catch (err) { sorry(err); }
}
// The form takes the place of the folder, and Back takes it away again.
function addServer() {
  if (!$('conn-form').hidden) return;
  $('conn-form').hidden = false;
  renderServers();
  $('conn-url').focus();
  openLayer(() => {
    $('conn-form').hidden = true;
    $('conn-form').reset();
    say($('conn-msg'), '');
    renderServers();
  });
}
$('conn-new').addEventListener('click', addServer);
$('conn-first').addEventListener('click', addServer);
$('conn-cancel').addEventListener('click', closeLayer);
// The name most would give it, as long as none's been typed.
$('conn-url').addEventListener('change', () => {
  const host = hostOf($('conn-url').value.trim());
  if (host && !$('conn-name').value) $('conn-name').value = (/^[\d.]+$/.test(host) ? 'nas' : host.split('.').slice(-2)[0]).replace(/[^\w-]/g, '');
});
$('conn-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const name = field('conn-name');
  try {
    state.info.connections = await api('POST', 'api/connections', {
      name, url: field('conn-url'), username: field('conn-user'), password: $('conn-pass').value, insecure: $('conn-insecure').checked,
    });
    browse.conn = null;
    await closeLayer();
    if (here.hash === address('remote', name)) openFolder([name]); else go(address('remote', name), true);
    toast('“' + name + '” saved');
  } catch (err) { say($('conn-msg'), err.message, 'err'); }
});

async function loadFolder() {
  const { conn, path } = browse, seq = ++browse.seq;
  $('entries').replaceChildren();
  moreEntries.of(0);
  $('entries-empty').hidden = true;
  browse.shown = [];
  browse.rows = new Map();
  renderChosen();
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
    const box = el('input', { type: 'checkbox', 'aria-label': 'Choose ' + e.name });
    box.addEventListener('click', () => chooseEntry(e.path, box.checked));
    const what = e.dir ? 'folder' : typeOf(e.name) || 'file';
    const text = [el('b', { text: e.name, title: e.name }), el('span', { text: joined([!e.dir && e.size >= 0 && bytes(e.size), e.modified && new Date(e.modified * 1000).toLocaleDateString([], { dateStyle: 'medium' })]) })];
    const mark = el('label', { class: 'mark' }, box, tick());
    // A folder opens; a file has nowhere to go, so it's ticked.
    const name = e.dir ? el('a', { class: 'x', href: address('remote', ...here.at, e.name) }, ...text) : el('div', { class: 'x', onclick: () => chooseEntry(e.path, !browse.selected.has(e.path)) }, ...text);
    $('entries').append(el('li', { class: 'row' }, tile(what), name,
      isMedia(what) ? round('Play ' + e.name, 'play', () => openPlayer({ kind: 'webdav', conn: browse.conn, path: e.path }, e.name)) : null, mark));
    browse.rows.set(e.path, box);
  }
  moreEntries.of(browse.shown.length);
  renderChosen();
}

function chooseEntry(path, on) {
  setRange(browse.shown.map((e) => e.path), browse.anchor, path, on, (k, v) => (v ? browse.selected.add(k) : browse.selected.delete(k)));
  browse.anchor = path;
  shiftHeld = false;
  renderChosen();
}
const allChosen = () => browse.shown.length > 0 && browse.shown.every((e) => browse.selected.has(e.path));
function renderChosen() {
  const some = (browse.entries || []).filter((e) => browse.selected.has(e.path)), n = some.length;
  for (const [path, box] of browse.rows) box.checked = browse.selected.has(path);
  $('browse-all').hidden = !browse.shown.length;
  $('browse-all').textContent = allChosen() ? 'None' : 'All';
  const dock = n > 0 && here.view === 'remote';
  $('browse-dock').hidden = !dock;
  page.classList.toggle('has-dock', dock);
  if (!dock) return;
  $('browse-count').textContent = n + ' chosen';
  $('browse-size').textContent = joined([!some.some((e) => e.dir) && bytes(some.reduce((sum, e) => sum + Math.max(0, e.size), 0)), 'to ' + folderName(browse.output)]);
}
$('browse-all').addEventListener('click', () => {
  const on = !allChosen();
  for (const e of browse.shown) if (on) browse.selected.add(e.path); else browse.selected.delete(e.path);
  renderChosen();
});
$('browse-clear').addEventListener('click', () => { browse.selected.clear(); renderChosen(); });
$('browse-up').addEventListener('click', () => goUp());
$('browse-filter').addEventListener('input', () => renderFolder());
$('browse-more').addEventListener('click', () => openMenu($('browse-more'), [
  { text: 'Download this folder', icon: 'download', do: () => fetchChosen([browse.path]) },
  { text: 'Save to', icon: 'folder', note: folderName(browse.output), do: whereTo },
  { text: 'Sort by', icon: 'sort', note: ENTRY_SORTS[prefs.entries || 'name'], more: () => sortMenu('entries', ENTRY_SORTS, () => renderFolder()) },
  null,
  { text: 'Remove this server', icon: 'trash', bad: true, do: () => removeConnection(browse.conn) },
]));
async function whereTo() {
  const dir = await pickFolder('Save to', browse.output);
  if (dir !== undefined) browse.output = dir;
  renderChosen();
}
$('browse-to').addEventListener('click', whereTo);

async function fetchChosen(paths) {
  $('browse-dl').disabled = true;
  try {
    const r = await api('POST', 'api/webdav/download', { conn: browse.conn, paths, output: browse.output });
    if (r.failed.length) toast(r.failed.length + ' didn’t start: ' + r.failed[0].error, true);
    onStarted.forEach((hear) => hear(r.started));
    if (r.started.length) toast(count(r.started.length, 'download') + ' started, into ' + folderName(r.output));
    browse.selected.clear();
    renderChosen();
  } catch (err) { sorry(err); }
  $('browse-dl').disabled = false;
}
$('browse-dl').addEventListener('click', () => fetchChosen([...browse.selected]));

// ---------- sharing a folder ----------

const sharing = { dir: '', who: 'password', at: 0, password: '' };

// Easy to read out and to type in: two words and a number.
const WORDS_A = 'amber breezy bright calm clear cosy crisp early easy fair fine fresh gentle glad golden grand green happy honest jolly kind lively lucky mellow merry mild misty neat noble quick quiet rapid ready rosy royal shiny silent silver simple smooth snowy soft solid sparkly spring steady still stormy strong summer sunny sweet swift tidy tiny upper vivid warm wavy wild windy winter witty young'.split(' ');
const WORDS_B = 'anchor apple bakery beach berry boat bridge brook candle canyon castle cedar cherry cloud coast comet coral creek dolphin falcon feather ferry field forest garden harbour hazel hill island jungle kettle lagoon lantern lemon lighthouse lily maple meadow mirror moon mountain ocean orchard otter owl palm pebble pepper pine planet pond puffin rainbow raven river sail shore sparrow star stone tulip valley violet willow'.split(' ');
function newPassword() {
  const r = crypto.getRandomValues(new Uint32Array(3));
  return WORDS_A[r[0] % WORDS_A.length] + '-' + WORDS_B[r[1] % WORDS_B.length] + '-' + String(1000 + (r[2] % 9000));
}

function openShare() {
  if (!$('share-pass').value) $('share-pass').value = newPassword();
  renderShareForm();
}
// The line that says which folder it is.
function showShared(id, dir) {
  const own = dir === state.info.downloads;
  $(id).querySelector('b').firstChild.data = folderName(dir);
  $(id).querySelector('small').textContent = shownDir(dir);
  $(id).querySelector('.f-own-one').hidden = !own;
}
function renderShareForm() {
  const locked = sharing.who === 'password';
  showShared('share-folder', sharing.dir || state.info.downloads);
  choices($('share-who'), [['password', 'With a password'], ['open', 'Anyone nearby'], ['local', inApp() ? 'Only this ' + thisThing() : 'Only this computer']], sharing.who, (v) => { sharing.who = v; renderShareForm(); });
  $('share-who-says').textContent = { password: '', open: 'Anyone on your network can open it, without a password.', local: 'Only what runs on this ' + thisThing() + ' can open it.' }[sharing.who];
  $('share-pass-field').hidden = $('share-user-field').hidden = !locked;
}

// Whether it's only for this computer itself.
const own = (url) => /\/\/(127\.|localhost|\[::1\])/.test(url);
function applyShare(s) {
  const key = JSON.stringify(s || null);
  if (applyShare.last === key) return;
  applyShare.last = key;
  state.share = s || null;
  page.classList.toggle('sharing', !!s);
  $('share-running').hidden = !s;
  $('share-form').hidden = !!s;
  if (s) {
    // The first that others can reach.
    sharing.at = Math.max(0, s.urls.findIndex((u) => !own(u)));
    hidePassword();
    renderShare();
  }
  renderHead();
}
function renderShare() {
  const s = state.share, local = s.urls.every(own);
  const short = (u) => u.replace(/^http:\/\//, '').replace(/\/$/, '');
  const url = s.urls[sharing.at] || '';
  showShared('share-now', s.root);
  $('share-says').textContent = local ? 'Open on this ' + thisThing() + ' only.' : 'Open to your network now' + (onIphone() ? ' while godl is on the screen' : '') + '. Point another phone’s camera here.';
  $('share-qr').closest('.code').hidden = local || !url;
  if (!local && url) $('share-qr').src = 'api/share/qr?i=' + sharing.at + '&of=' + encodeURIComponent(url);
  $('share-url').textContent = short(url);
  $('share-url').href = url;
  // One may be on several networks, and only one of them the right one.
  const others = s.urls.map((u, i) => [u, i]).filter(([u]) => local || !own(u));
  $('share-others').replaceChildren(...(others.length < 2 ? [] : others.map(([u, i]) => el('button', {
    type: 'button', class: 'chip gl', 'aria-pressed': String(i === sharing.at), text: short(u), onclick: () => { sharing.at = i; renderShare(); },
  }))));
  $('share-pass-line').hidden = !s.protected;
  $('share-write-now').checked = s.allow_write;
  $('share-write-says').textContent = s.allow_write ? 'They can change this folder.' : 'They can only look and copy.';
  $('share-note').textContent = [
    s.protected ? s.username ? 'Sign in as “' + s.username + '”.' : 'Any username will do.' : 'No password is needed.',
    'As a drive, it’s ' + short(url) + '/dav/ (WebDAV).',
    s.tls ? 'Browsers warn about the certificate, because godl made it itself.' : '',
  ].filter(Boolean).join(' ');
}
$('share-copy').addEventListener('click', async () => {
  if (!await copyText(state.share.urls[sharing.at])) return;
  $('share-copy').textContent = 'Copied';
  setTimeout(() => ($('share-copy').textContent = 'Copy'), 1800);
});

// It's only asked for when it's to be shown.
function hidePassword() {
  sharing.password = '';
  $('share-pass-shown').textContent = '••••••••';
  $('share-pass-do').textContent = 'Show';
}
$('share-pass-line').addEventListener('click', async () => {
  if (sharing.password) { hidePassword(); return; }
  try {
    sharing.password = (await api('GET', 'api/share/password')).password;
    $('share-pass-shown').textContent = sharing.password;
    $('share-pass-do').textContent = 'Hide';
  } catch (err) { sorry(err); }
});
$('share-write-now').addEventListener('change', async (e) => {
  try { applyShare(await api('PUT', 'api/share', { allow_write: e.target.checked })); } catch (err) { sorry(err); e.target.checked = !e.target.checked; }
});

// Has godl share it. When that's a whole drive, say, it wants to hear so.
async function shareIt(method, what) {
  try { return await api(method, 'api/share', what); } catch (err) {
    if (err.status !== 409) throw err;
    if (!await ask('Share all of that?', sentence(err), [['Share all of it', true, 'cta']])) return null;
  }
  return api(method, 'api/share', Object.assign({ whole: true }, what));
}
$('share-folder').addEventListener('click', async () => {
  const dir = await pickFolder('Share a folder', sharing.dir, state.info.downloads, { share: true });
  if (dir !== undefined) sharing.dir = dir;
  renderShareForm();
});
// The address and the password stay as they are.
$('share-now').addEventListener('click', async () => {
  const dir = await pickFolder('Share another folder', state.share.root, state.info.downloads, { share: true, note: 'The address and the password stay the same.' });
  if (dir === undefined || !state.share) return;
  try {
    const s = await shareIt('PUT', { dir: dir || state.info.downloads });
    if (!s) return;
    sharing.dir = dir;
    applyShare(s);
    toast('Sharing “' + folderName(s.root) + '” now');
  } catch (err) { sorry(err); }
});
$('share-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const locked = sharing.who === 'password', msg = $('share-msg');
  if (locked && !field('share-pass')) { say(msg, 'Choose a password first.', 'err'); $('share-pass').focus(); return; }
  say(msg, '');
  try {
    const s = await shareIt('POST', {
      dir: sharing.dir, port: +$('share-port').value || 8080, host: sharing.who === 'local' ? '127.0.0.1' : '0.0.0.0',
      username: locked ? field('share-user') : '', password: locked ? field('share-pass') : '',
      allow_write: $('share-write').checked, self_signed: $('share-tls').checked, insecure_no_auth: sharing.who === 'open',
    });
    if (!s) return;
    applyShare(s);
    $('share-pass').value = '';
    window.scrollTo(0, 0);
  } catch (err) { say(msg, err.message, 'err'); }
});
$('share-stop').addEventListener('click', async () => {
  try { await api('DELETE', 'api/share'); applyShare(null); openShare(); toast('No longer shared'); } catch (err) { sorry(err); }
});
// What was wrong is being put right.
for (const f of ['conn', 'share', 'net', 'tb']) $(f + '-form').addEventListener('input', () => say($(f + '-msg'), ''));

// ---------- settings ----------
//
// Each is kept as soon as it's changed.

const LIMITS = ['64K', '128K', '256K', '512K', '1M', '1.5M', '2M', '3M', '4M', '5M', '6M', '8M', '10M', '12M', '15M', '20M', '25M', '30M', '40M', '50M', '60M', '80M', '100M', '150M', '200M', '300M', '500M'];
const perSecond = (s) => {
  const [, n, unit] = /^([\d.]+)\s*([kmg]?)/i.exec(s.trim()) || [];
  return n ? n * ({ k: 1024, m: 1048576, g: 1073741824 }[unit.toLowerCase()] || 1) : 0;
};

function fillSettings() {
  const s = state.info && state.info.settings;
  if (!s) return;
  const { downloads, usual_downloads: usual } = state.info;
  $('s-dir').querySelector('small').textContent = shownDir(downloads);
  $('s-dir-usual').hidden = !s.download_dir;
  $('s-dir-usual').querySelector('small').textContent = shownDir(usual || '');
  $('s-max').textContent = s.max_concurrent || 'No limit';
  $('s-max').classList.toggle('word', !s.max_concurrent);
  $('s-less').disabled = s.max_concurrent === 1;
  $('s-more').disabled = !s.max_concurrent;
  const limit = perSecond(s.global_rate_limit), at = LIMITS.findIndex((l) => perSecond(l) >= limit);
  $('s-rate').value = String(limit && at >= 0 ? at : LIMITS.length);
  showLimit(limit);
  $('s-each').value = s.default_rate_limit;
  $('s-retry').checked = s.auto_retry;
  $('s-times').value = s.auto_retry_max_attempts;
  $('l-times').hidden = !s.auto_retry;
  $('s-notify').checked = s.notify_on_complete;
  $('s-tray').checked = s.show_tray;
  $('s-port').value = s.webui_port;
  $('s-wifi').checked = s.wifi_only;
  $('s-hours').checked = s.hours_on;
  $('hours').hidden = !s.hours_on;
  $('s-from').value = clockValue(s.hours_from);
  $('s-to').value = clockValue(s.hours_to);
  // Hours that go past midnight are in two parts of the day.
  const day = 24 * 60, parts = s.hours_from < s.hours_to ? [[s.hours_from, s.hours_to], [0, 0]] : [[0, s.hours_to], [s.hours_from, day]];
  document.querySelectorAll('.day i').forEach((i, n) => (i.style.transform = 'translateX(' + (parts[n][0] / day) * 100 + '%) scaleX(' + (parts[n][1] - parts[n][0]) / day + ')'));
  $('s-unpack').checked = s.unpack;
  $('s-clean').checked = s.unpack_clean;
  $('s-clean').parentElement.hidden = !s.unpack;
  $('s-sort').checked = s.sort;
  $('to-folders').hidden = !s.sort;
  renderKinds();
  $('s-auto').checked = s.follow_auto;
  $('s-auto-says').textContent = s.follow_auto ? 'By themselves, of all you follow' : 'godl tells you, and you choose';
  $('s-follow').value = s.follow_hours;
  showHours();
  $('s-gentle').checked = s.site_gentle;
  $('gentle').hidden = !s.site_gentle;
  for (const g of GENTLE) {
    // One set in the terminal can be between two of these.
    const at = g.steps.findIndex((n) => (n || g.none || 0) >= (s[g.key] || g.none || 0));
    $(g.id).value = at < 0 ? g.steps.length - 1 : at;
    showGentle(g, s[g.key]);
  }
  $('s-net').checked = s.webui_network;
  const lan = state.info.lan && state.info.lan[0];
  $('s-net-says').textContent = s.webui_network && lan ? 'At ' + lan + ':' + s.webui_port + ', as “' + s.webui_username + '”.' : 'On your own network, with a password.';
  $('net-form').hidden = true;
  $('tb-form').hidden = s.torbox_key_set;
  $('tb-about').hidden = s.torbox_key_set;
  $('tb-on').hidden = !s.torbox_key_set;
  $('s-tb-default').checked = s.torbox_default;
  $('s-tb-keep').checked = s.torbox_keep;
  onSettings.forEach((hear) => hear(s));
}
function showLimit(limit = perSecond(LIMITS[$('s-rate').value] || '')) {
  $('s-rate-says').textContent = limit ? rate(limit) : 'None';
  $('s-rate-fill').style.width = 'calc(34px + (100% - 34px) * ' + $('s-rate').value / LIMITS.length + ')';
}

const everyHours = (n) => (n === 1 ? 'every hour' : n === 24 ? 'once a day' : 'every ' + n + ' hours');
function showHours() {
  const n = +$('s-follow').value, says = everyHours(n)[0].toUpperCase() + everyHours(n).slice(1);
  $('s-follow-says').textContent = says;
  $('s-follow').setAttribute('aria-valuetext', says);
  $('s-follow-fill').style.width = 'calc(34px + (100% - 34px) * ' + (n - 1) / 23 + ')';
}

// How easy to go on video sites. A limit of 0 is none, and more than any.
const GENTLE = [
  { id: 's-site-once', key: 'site_at_once', steps: [1, 2, 3, 4, 5, 6, 8, 10], says: String },
  { id: 's-site-gap', key: 'site_gap', steps: [0, 5, 10, 15, 20, 30, 45, 60, 90, 120, 180, 300], says: (n) => (n === 0 ? 'None' : 'About ' + (n < 120 ? n + ' s' : n / 60 + ' min')) },
  { id: 's-site-hour', key: 'site_hourly', none: Infinity, steps: [10, 20, 30, 50, 75, 100, 150, 200, 300, 500, 1000, 0], says: (n) => (n ? String(n) : 'No limit') },
];
function showGentle(g, n = g.steps[$(g.id).value]) {
  const range = $(g.id), line = range.closest('.line');
  line.querySelector('em').textContent = g.says(n);
  range.setAttribute('aria-valuetext', g.says(n));
  line.querySelector('.tube i').style.width = 'calc(34px + (100% - 34px) * ' + range.value / (g.steps.length - 1) + ')';
}

// Says whether it was kept. One after the other, as each sends them all.
let saving = Promise.resolve();
function save(change) {
  saving = saving.then(async () => {
    const s = state.info.settings, body = { webui_password: '', torbox_api_key: '', torbox_key_clear: false };
    for (const k of ['max_concurrent', 'default_rate_limit', 'global_rate_limit', 'auto_retry', 'auto_retry_max_attempts', 'notify_on_complete', 'show_tray', 'wifi_only', 'hours_on', 'hours_from', 'hours_to', 'unpack', 'unpack_clean', 'sort', 'sort_folders', 'follow_hours', 'follow_auto', 'download_dir', 'sign_in_with', 'site_gentle', 'site_at_once', 'site_gap', 'site_hourly', 'hours_days', 'slow_on', 'slow_from', 'slow_to', 'slow_days', 'slow_rate', 'proxy_sites', 'min_free', 'clean_on', 'clean_days', 'look_up_names', 'save_lyrics', 'sponsors', 'telegram_send', 'telegram_delete', 'webui', 'webui_port', 'webui_network', 'webui_username', 'torbox_default', 'torbox_keep']) body[k] = s[k];
    state.info.settings = await api('PUT', 'api/settings', Object.assign(body, change));
    if (change.download_dir !== undefined) await downloadsMoved();
  });
  const done = saving.then(() => { fillSettings(); return true; });
  saving = saving.catch(() => {});
  return done;
}
const keep = (change, said) => save(change).then(() => said && toast(said), (err) => { sorry(err); fillSettings(); });

// Where that is now is godl's to say, and more than one place shows it.
async function downloadsMoved() {
  const { downloads, usual_downloads } = await api('GET', 'api/state');
  Object.assign(state.info, { downloads, usual_downloads });
  renderShareForm();
  if (state.share) renderShare();
  renderNew();
  renderChosen();
}
const keepDownloads = (dir) => keep({ download_dir: dir }).then(() => { if (state.info.settings.download_dir === dir) toast('New downloads go to “' + folderName('') + '” now'); });
$('s-dir').addEventListener('click', async () => {
  const s = state.info.settings;
  const dir = await pickFolder('Download folder', s.download_dir, state.info.usual_downloads || state.info.downloads, { note: 'New downloads go here. What you already have stays where it is.' });
  if (dir !== undefined && dir !== s.download_dir) keepDownloads(dir);
});
$('s-dir-usual').addEventListener('click', () => { keepDownloads('').then(() => $('s-dir').focus()); });

const step = (by) => () => {
  const n = state.info.settings.max_concurrent;
  keep({ max_concurrent: by > 0 ? (n === 10 ? 0 : n + 1) : n ? Math.max(1, n - 1) : 10 });
};
$('s-less').addEventListener('click', step(-1));
$('s-more').addEventListener('click', step(1));
$('s-rate').max = LIMITS.length;
$('s-rate').addEventListener('input', () => showLimit());
$('s-rate').addEventListener('change', () => keep({ global_rate_limit: LIMITS[$('s-rate').value] || '' }));
$('s-follow').addEventListener('input', showHours);
$('s-auto').addEventListener('change', (e) => keep({ follow_auto: e.target.checked }));
$('s-follow').addEventListener('change', () => keep({ follow_hours: +$('s-follow').value }));
for (const g of GENTLE) {
  $(g.id).max = g.steps.length - 1;
  $(g.id).addEventListener('input', () => showGentle(g));
  $(g.id).addEventListener('change', () => keep({ [g.key]: g.steps[$(g.id).value] }));
}
$('s-each').addEventListener('change', () => keep({ default_rate_limit: field('s-each') }, 'Saved'));
$('s-times').addEventListener('change', () => keep({ auto_retry_max_attempts: +$('s-times').value || 1 }, 'Saved'));
for (const [id, key] of [['s-retry', 'auto_retry'], ['s-notify', 'notify_on_complete'], ['s-tray', 'show_tray'], ['s-wifi', 'wifi_only'], ['s-hours', 'hours_on'], ['s-unpack', 'unpack'], ['s-clean', 'unpack_clean'], ['s-sort', 'sort'], ['s-gentle', 'site_gentle'], ['s-tb-default', 'torbox_default'], ['s-tb-keep', 'torbox_keep']]) {
  $(id).addEventListener('change', (e) => keep({ [key]: e.target.checked }));
}

// ---------- when, and where each kind goes ----------

const clockValue = (m) => String(Math.floor(m / 60)).padStart(2, '0') + ':' + String(m % 60).padStart(2, '0');
const clockTime = (d) => d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
for (const [id, key] of [['s-from', 'hours_from'], ['s-to', 'hours_to']]) {
  $(id).addEventListener('change', (e) => {
    const [h, m] = e.target.value.split(':').map(Number);
    if (e.target.value) keep({ [key]: h * 60 + m }); else fillSettings();
  });
}

const FOLDERS = [['film', 'Videos', '.mp4, .mkv, YouTube…'], ['note', 'Music', '.mp3, .flac, .m4a…'], ['picture', 'Pictures', '.jpg, .png, .heic…'],
  ['doc', 'Documents', '.pdf, .docx, .xlsx…'], ['app', 'Apps', '.apk, .exe, .dmg…'], ['zip', 'Archives', 'What isn’t unpacked']];
const usualFolder = (word) => state.info.downloads.replace(/[\\/]$/, '') + (state.info.downloads.includes('\\') ? '\\' : '/') + word;
const kindFolder = (type) => state.info.settings.sort_folders[type] || usualFolder((FOLDERS.find(([t]) => t === type) || [])[1] || '');
function renderKinds() {
  const own = state.info.settings.sort_folders;
  $('kinds').replaceChildren(...FOLDERS.map(([type, name, what]) => el('li', { class: 'row' }, tile(type),
    el('button', { type: 'button', class: 'x', onclick: () => chooseKind(type, name) }, el('b', { text: name }), el('span', { text: own[type] ? shownDir(own[type]) : onIphone() ? what.replace(', YouTube', '') : what })), el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next')))),
  el('li', { class: 'row' }, tile('file'), el('div', { class: 'x' }, el('b', { text: 'Everything else' }), el('span', { text: 'Stays in ' + folderName('') }))));
}
async function chooseKind(type, name) {
  const usual = usualFolder(name), dir = await pickFolder(name, state.info.settings.sort_folders[type] || '', usual);
  if (dir === undefined) return;
  const all = Object.assign({}, state.info.settings.sort_folders);
  if (dir) all[type] = dir; else delete all[type];
  keep({ sort_folders: all }, 'Saved');
}
addPage('settings', 'folders', { title: 'Folders' });

// ---------- the page itself, and other devices ----------

$('s-net').addEventListener('change', async () => {
  const s = state.info.settings;
  if (!$('s-net').checked) {
    $('net-form').hidden = true;
    if (!s.webui_network) return;
    if (await ask('Close it to other devices?', 'They can’t open this page any more.', [['Close it', true, 'cta']])) moveTo({ webui_network: false });
    else $('s-net').checked = true;
    return;
  }
  if (s.webui_network) return;
  $('s-user').value = s.webui_username || 'godl';
  $('s-pass').placeholder = s.webui_password_set ? 'Empty keeps the one you have' : '';
  $('net-form').hidden = false;
  $(s.webui_username && !s.webui_password_set ? 's-pass' : 's-user').focus();
});
$('net-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const username = field('s-user'), password = $('s-pass').value;
  if (!username || !(password || state.info.settings.webui_password_set)) { say($('net-msg'), 'Choose a username and a password first.', 'err'); return; }
  try { await moveTo({ webui_network: true, webui_username: username, webui_password: password }, true); } catch (err) { say($('net-msg'), err.message, 'err'); }
});
$('s-port').addEventListener('change', async () => {
  const port = +$('s-port').value;
  if (port === state.info.settings.webui_port) return;
  if (await ask('Move this page to port ' + port + '?', 'It opens there straight away.', [['Move it', true, 'cta']])) moveTo({ webui_port: port });
  else fillSettings();
});
$('s-off').addEventListener('click', async () => {
  if (await ask('Turn this page off?', 'Downloads go on. Running “godl web” in a terminal opens it again.', [['Turn it off', true, 'cta']])) moveTo({ webui: false });
});

// The page is served afresh after these, maybe elsewhere.
async function moveTo(change, tell) {
  const port = state.info.settings.webui_port;
  try { await save(change); } catch (err) { if (tell) throw err; sorry(err); fillSettings(); return; }
  leaveFeed();
  state.left = true;
  if (change.webui === false) { banner('This page is off. Running “godl web” in a terminal opens it again.'); return; }
  banner(change.webui_network ? 'Saved. Sign in with the username and password you’ve just chosen…' : 'Saved. Opening it again…');
  setTimeout(async () => {
    const now = state.info.settings.webui_port;
    if (now !== port) { location.port = String(now); return; }
    // With https turned on in a terminal, it's at another address now.
    try { await fetch('manifest.webmanifest', { cache: 'no-store' }); location.reload(); } catch { banner('This page has moved. Run “godl web” in a terminal to open it again.'); }
  }, 1200);
}

// ---------- TorBox ----------

$('tb-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const key = field('s-tb-key'), msg = $('tb-msg');
  if (!key) { say(msg, 'Paste your key first.', 'err'); $('s-tb-key').focus(); return; }
  say(msg, 'Checking it with TorBox…');
  try {
    await save({ torbox_api_key: key, torbox_default: true });
    $('s-tb-key').value = '';
    say(msg, '');
    toast('Connected to TorBox');
  } catch (err) { say(msg, err.message, 'err'); }
});
$('tb-off').addEventListener('click', async () => {
  if (await ask('Disconnect from TorBox?', 'godl forgets your key. Torrents are downloaded directly again.', [['Disconnect', true, 'cta']])) keep({ torbox_key_clear: true }, 'Disconnected');
});

// ---------- player ----------
//
// Plays in the page. Files the browser reads as they are go straight
// to it (seeking is the browser's own). Everything else arrives as a
// stream godl repackages on the fly, its picture copied, or converted if
// the browser can't show it. That comes in one of two forms. Apple's
// browsers read it as HLS, with the whole film in it. For others it's one
// that can't be seeked inside, so a seek or a change of audio
// language restarts it at the new position. `offset` is where the
// current stream starts in the film; the video element's own clock
// counts from there.

const P = {
  req: null,         // what was asked for
  files: [], main: 0,   // what else there is to play: {n, name}; and which of it plays unasked
  id: null, info: null, plays: false, offset: 0,
  direct: false,     // the file as it is
  convert: false,    // with its picture converted
  whole: false,      // the browser can go anywhere in it by itself
  audio: 0, subs: -1, cues: null, seeking: false,
  told: 0,           // where it was when that was last kept
  soft: null, tried: false,   // played by soft.js, and whether that was tried
};
const video = $('p-video');
let subTrack = null;

function playerWait(text) {
  $('p-wait').textContent = text || '';
  $('p-wait').hidden = !text;
  $('player').classList.toggle('waiting', !!text);
}

function openPlayer(req, title, jobID) {
  P.req = req;
  P.files = [];
  $('p-title').textContent = title;
  showFiles();
  // It covers the page, so nothing there is to be reached meanwhile. What
  // just happened is still told.
  $('player').append($('toasts'));
  for (const n of page.children) n.inert = n !== $('player');
  $('player').hidden = false;
  page.style.overflow = 'hidden';
  stillWater(true);
  $('player').focus({ preventScroll: true });
  openLayer(endPlayer);
  if (jobID) loadFiles(jobID);
  startSession();
}

function endPlayer() {
  keepPlace();
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  $('player').hidden = true;
  page.append($('toasts'));
  for (const n of page.children) n.inert = false;
  page.style.overflow = '';
  P.req = null;
  onClosed.forEach((hear) => hear());
  reset();
  stillWater(false);
}

// Taking the address away drops the connection, which stops godl's ffmpeg.
function reset() {
  const { soft } = P;
  // The app's web view keeps the connection, so godl is told.
  if (P.id) api('DELETE', 'api/play/' + P.id).catch(() => {});
  Object.assign(P, { id: null, info: null, plays: false, direct: false, convert: false, whole: false, offset: 0, audio: 0, subs: -1, cues: null, seeking: false, told: 0, soft: null, tried: false });
  if (soft) soft.close();
  halt();
  video.removeAttribute('src');
  video.load();
  applyCues();
  showTime();
  playerWait('');
  $('player').className = 'player' + (P.req && P.req.kind === 'channel' ? ' live' : '');
  $('p-full').hidden = false;
  $('p-fallback').hidden = $('p-ext').hidden = $('p-audio-wrap').hidden = $('p-subs-wrap').hidden = $('p-note').hidden = true;
}

// Where there's more than one to play, another can be chosen.
async function loadFiles(jobID) {
  try {
    const { files, listed } = await api('GET', 'api/jobs/' + encodeURIComponent(jobID) + '/files');
    if (files.length < 2 || !P.req || P.req.job !== jobID) return;
    const dir = commonFolder(files.map((f) => f.name));
    P.files = files.map((f) => ({ file: f.name, name: f.name.slice(dir.length) }));
    // An album or a playlist has an order of its own, and begins with its first.
    if (!listed) P.files.sort((a, b) => collator.compare(a.name, b.name));
    P.main = listed ? files[0].name : files.reduce((a, b) => (b.size > a.size ? b : a)).name;
    $('p-file').replaceChildren(...P.files.map((f) => el('option', { value: f.file, text: f.name })));
    showFiles();
    showPlay();
  } catch { /* the main file still plays */ }
}
const thisFile = () => P.files.find((f) => f.file === (P.req.file || (P.info && P.info.file) || P.main));
function showFiles() {
  const many = P.files.length > 1, f = many && thisFile();
  $('p-file-wrap').hidden = !many;
  if (!f) return;
  $('p-file').value = f.file;
  $('p-title').textContent = f.name;
}
function playFile(file) {
  keepPlace();
  P.req = Object.assign({}, P.req, { file });
  showFiles();
  startSession();
}
$('p-file').addEventListener('change', () => playFile($('p-file').value));

async function startSession() {
  const req = P.req;
  reset();
  onPlay.forEach((hear) => hear(null));
  playerWait(req.kind === 'link' ? 'Looking the video up…' : 'Opening…');
  let r;
  try {
    r = await api('POST', 'api/play/open', req);
  } catch (err) {
    if (P.req !== req) return;
    const refused = req.kind === 'link' && !req.cookies && !state.info.settings.sign_in_with && /thinks this is a bot$|needs an account$/.test(err.message);
    showFallback('It didn’t open', err.message + (refused ? '. In Settings, godl can be told to use the sign-in of one of your browsers.' : ''));
    return;
  }
  if (P.req !== req) return;
  r.audio = r.audio || [];
  r.subs = r.subs || [];
  Object.assign(P, { id: r.id, info: r, direct: r.direct });
  if (req.kind === 'link' && r.name) $('p-title').textContent = r.name;
  showFiles();
  $('player').classList.toggle('music', !r.video);
  $('p-ext').hidden = onIphone() && !playedFile();
  showSounds();
  $('p-subs').replaceChildren(el('option', { value: '-1', text: 'No subtitles' }), ...r.subs.map((t) => el('option', { value: String(t.index), disabled: !t.text, text: trackLabel(t, 'Subtitles') + (t.text ? '' : ' (not supported)') })));
  $('p-subs-wrap').hidden = r.subs.length === 0;
  showTime();
  showArriving();
  onPlay.forEach((hear) => hear(r));
  if (r.live) { tuneIn(); return; }

  const v = r.video;
  // Of a file as it is, the browser says itself if it can't.
  P.plays = !v || (v.mime ? video.canPlayType(v.mime) !== '' || !!(window.MediaSource && MediaSource.isTypeSupported(v.mime)) || (r.direct && inApp()) : r.direct);
  const [ext] = /\.\w+$/.exec(r.file || r.name || '') || [''];
  // Back from the TV, it goes on from there.
  const at = req.from || r.at || keptPlace();
  delete req.from;
  if (inApp() && (onIphone() ? !iphonePlays(ext) : !!v && (OLD.includes(v.codec) || v.mixed || !P.plays)) && await playOld(at)) return;
  if (onIphone() && !iphonePlays(ext)) {
    P.plays = false;
    showFallback('iOS can’t play ' + ext + ' files', 'godl can’t convert them on an ' + thisThing() + ', but another app, such as VLC, can play it as it is.', true);
    return;
  }
  if (!P.plays && r.converts) convertIt();
  if (!P.plays) {
    showFallback(browserName() + ' can’t show ' + v.codec.toUpperCase() + ' video', 'godl can’t convert it here, but another app can play it as it is.', true);
    return;
  }
  goingOn(at);
  load(at);
}
function goingOn(at) {
  P.told = at;
  if (at >= 1) toast('Going on from ' + clock(at));
}

// ---------- what a phone doesn't know ----------
//
// Old kinds of video, which no phone's browser shows and its ffmpeg can't
// convert. soft.js decodes them in the page.

const OLD = 'mpeg4 msmpeg4v1 msmpeg4v2 msmpeg4v3 mpeg1video mpeg2video wmv1 wmv2 wmv3 vc1 h263 flv1 vp6 vp6f vp6a mjpeg dvvideo'.split(' ');

// Answers whether there's nothing more to do: it plays, or it's been said
// why not, or it was closed meanwhile.
async function playOld(at, asFilm) {
  const { id, info: r } = P;
  if (P.tried) return false;
  P.tried = true;
  // Of these, ffprobe has said it all: there's no chip for them.
  if (r.video && ['hevc', 'av1'].includes(r.video.codec) && !onIphone()) { tooMuch(r.video.codec.toUpperCase()); return true; }
  if (!asFilm) playerWait('Loading…');
  let soft;
  try {
    const { playSoftly } = await import('./soft.js');
    if (P.id !== id) return true;
    P.soft = soft = playSoftly('api/play/' + id + '/file', video, !!r.video);
    await soft.soft.open(at, onIphone() ? undefined : P.audio);
    if (asFilm && !soft.soft.v) throw new Error('There’s no picture in it');
  } catch (err) {
    if (P.id !== id) return true;
    if (soft) soft.close();
    P.soft = null;
    if (asFilm) return false;
    playerWait('');
    if (err.name === 'read') { P.plays = false; showFallback('It couldn’t be read', err.message, true); }
    if (err.name === 'much') tooMuch(err.message);
    return err.name === 'read' || err.name === 'much';
  }
  soft.wear();
  Object.assign(P, { plays: true, direct: false, whole: true, offset: 0, audio: soft.soft.track });
  // An iPhone only now hears what's in it.
  r.video = soft.soft.v ? r.video || {} : null;
  if (!r.audio.length) r.audio = soft.soft.tracks;
  $('player').classList.toggle('music', !r.video);
  $('p-full').hidden = !$('player').requestFullscreen;
  showSounds();
  goingOn(at);
  if (soft.soft.sounds.length && !soft.soft.a) toast('It plays without its sound: godl can’t decode ' + soft.soft.sounds[0].name.toUpperCase() + ' here. Another app may.', true);
  applyCues();
  video.play().catch(() => {});
  return true;
}
function tooMuch(what) {
  P.plays = false;
  showFallback('This video is too much for this ' + thisThing(), (/^\d/.test(what) ? 'It’s ' + what + ', which is more than it can decode.' : 'It’s in ' + what + ', and this ' + thisThing() + ' has no chip for that.') + ' Another app, such as VLC, may still manage.', true);
}
video.addEventListener('softerror', () => {
  keepPlace();
  P.plays = false;
  showFallback('It can’t go on', P.soft.soft.error, true);
});
video.addEventListener('slow', () => playAside('This ' + thisThing() + ' can’t keep up', 'The picture stays behind the sound, even with parts of it left out. Another app, such as VLC, may do better.'));
// The sound of a film may play without its picture, and nobody says why.
video.addEventListener('loadeddata', () => {
  if (inApp() && P.direct && P.info.video && !P.soft && !video.videoWidth) playOld(now(), true);
});

function showSounds() {
  const { audio } = P.info;
  $('p-audio').replaceChildren(...audio.map((t) => el('option', { value: String(t.index), text: trackLabel(t, 'Track') })));
  $('p-audio').value = String(P.audio);
  $('p-audio-wrap').hidden = audio.length < 2 || (onIphone() && !P.soft);
}

// Has godl convert the picture, which takes a computer that can keep up.
function convertIt() {
  Object.assign(P, { plays: true, direct: false, convert: true });
  toast(browserName() + ' can’t show this video as it is, so godl converts it. If it keeps stopping, play it in another app.');
}

// Going by its name: what Apple says it plays. What's in it only shows when
// it's played.
const IPHONE_PLAYS = '.mp4 .m4v .mov .qt .3gp .3gpp .3g2 .mp3 .m4a .m4b .m4r .aac .wav .aiff .aif .aifc .caf .flac .ac3 .eac3 .ec3'.split(' ');
// What only some versions do, which the web view knows.
const IPHONE_MAY = new Map([['.webm', 'video/webm'], ['.weba', 'audio/webm'], ['.ogv', 'video/ogg'], ['.ogg', 'audio/ogg'], ['.oga', 'audio/ogg'], ['.opus', 'audio/ogg; codecs=opus'],
  ['.amr', 'audio/amr'], ['.au', 'audio/basic'], ['.mp2', 'audio/mpeg; codecs=mp2']]);
function iphonePlays(ext) {
  const e = ext.toLowerCase(), may = IPHONE_MAY.get(e);
  return !e || IPHONE_PLAYS.includes(e) || (!!may && video.canPlayType(may) !== '');
}

function trackLabel(t, fallback) {
  const parts = [langName(t.language), t.title].filter(Boolean);
  const label = [...new Set(parts)].join(', ') || fallback + ' ' + (t.index + 1);
  return label + (t.codec && t.codec !== 'aac' && t.codec !== 'webvtt' ? ' · ' + t.codec.toUpperCase() : '');
}

// Each load has its own number, by which godl knows which stream is the old one.
let loads = 0;
async function load(t) {
  const id = P.id;
  if (P.info.live) { tuneIn(); return; }
  P.whole = P.direct || readsHls();
  if (P.whole) {
    let src = 'api/play/' + id + '/file';
    if (!P.direct) {
      playerWait(P.convert ? 'Converting…' : 'Loading…');
      try {
        src = (await api('GET', 'api/play/' + id + '/film?audio=' + P.audio + (P.convert ? '&convert=1' : ''))).url.slice(1);
      } catch (err) {
        if (P.id !== id) return;
        P.plays = false;
        showFallback('It couldn’t be read', err.message, true);
        return;
      }
      if (P.id !== id) return;
    }
    P.offset = 0;
    video.src = src;
    if (t) {
      video.currentTime = t;
      // Not every browser takes that before it knows how long it is.
      video.addEventListener('loadedmetadata', () => {
        if (video.getAttribute('src') === src && Math.abs(video.currentTime - t) > 1) video.currentTime = t;
      }, { once: true });
    }
  } else {
    playerWait(P.convert ? 'Converting…' : 'Loading…');
    let start = P.convert ? t : 0;
    // A picture that's copied begins at a keyframe.
    if (t > 0 && !P.convert) {
      try { start = (await api('GET', 'api/play/' + id + '/seek?t=' + t.toFixed(2))).start; } catch { start = t; }
    }
    if (P.id !== id) return;
    P.offset = start;
    video.src = 'api/play/' + id + '/stream?audio=' + P.audio + '&t=' + start.toFixed(3) + (P.convert ? '&convert=1' : '') + '&n=' + ++loads;
  }
  applyCues();
  video.play().catch(() => {});
}

// One that's still on its way says how much of it is here.
function showArriving() {
  const j = P.req && P.req.job && state.jobs.get(P.req.job), on = !!j && j.status === 'active' && j.total > 0;
  $('p-note').hidden = !on;
  if (on) $('p-note').textContent = 'Still arriving · ' + percent(j.done, j.total);
}

// ---------- where it was stopped ----------
//
// Of a download, godl keeps that; of what's on a server or behind a link,
// this browser does. Nobody wants a song to go on from its middle.

const LONG = 20 * 60;
const placeKey = () => (!P.req ? '' : P.req.kind === 'webdav' ? P.req.conn + ':' + P.req.path : P.req.kind === 'link' ? P.req.link : '');
function keptPlace() {
  const p = (prefs.places || {})[placeKey()];
  return p ? p[0] : 0;
}
function keepPlace() {
  const t = now(), length = duration(), id = P.id;
  if (!id || !P.plays || !length || (!P.info.video && length < LONG) || Math.abs(t - P.told) < 2) return;
  P.told = t;
  const key = placeKey();
  if (!key) { api('POST', 'api/play/' + id + '/at', { t, length }).catch(() => {}); return; }
  // Its last few minutes are for the names.
  const all = Object.entries(prefs.places || {}).filter(([k]) => k !== key).slice(-40);
  if (t > 20 && t < length * 0.95) all.push([key, [Math.floor(t), Math.floor(length)]]);
  prefs.places = Object.fromEntries(all);
  savePrefs();
}
setInterval(() => { if (!video.paused) keepPlace(); if (P.id) showArriving(); }, 10000);
window.addEventListener('pagehide', () => {
  keepPlace();
  // Should it be shown again, it goes on by itself.
  if (P.id) fetch('api/play/' + P.id, { method: 'DELETE', keepalive: true }).catch(() => {});
});
document.addEventListener('visibilitychange', () => { if (document.hidden) keepPlace(); });

// ---------- its controls ----------

const now = () => P.offset + (video.currentTime || 0);
const duration = () => (P.info && P.info.duration) || (isFinite(video.duration) && !(P.info && P.info.live) ? video.duration : 0);

function showTime(t = now()) {
  const d = duration(), bar = $('p-seek');
  if (!P.seeking) bar.value = d ? String(Math.round((t / d) * 1000)) : '0';
  bar.disabled = !d;
  $('p-done').style.width = 'calc(30px + (100% - 30px) * ' + bar.value / 1000 + ')';
  bar.setAttribute('aria-valuetext', clock(t));
  $('p-cur').textContent = clock(t);
  $('p-dur').textContent = clock(d);
  // As much as the browser has.
  let got = 0;
  for (let i = 0; i < video.buffered.length; i++) {
    if (video.buffered.start(i) <= video.currentTime + 1) got = P.offset + video.buffered.end(i);
  }
  $('p-got').style.transform = 'scaleX(' + (d ? Math.min(1, got / d).toFixed(3) : 0) + ')';
}
function showPlaying() {
  setIcon($('p-play').firstElementChild, video.paused ? 'play' : 'pause');
  $('p-play').setAttribute('aria-label', video.paused ? 'Play' : 'Pause');
  $('p-play').title = video.paused ? 'Play' : 'Pause';
  if (video.paused) keepPlace();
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
  if (P.info && P.info.live) { fellOff(); return; }
  const at = now(), was = P.plays;
  P.plays = false;
  // The browser doesn't say why, but asking for it again may.
  let why = '';
  try {
    const stop = new AbortController(), resp = await fetch(src, { signal: stop.signal });
    if (!resp.ok) why = (await resp.json().catch(() => ({}))).error || resp.statusText;
    stop.abort();
  } catch (err) { why = err.message; }
  if (video.getAttribute('src') !== src) return;
  // Some films are said to be longer than what's in them.
  if (P.whole && !P.direct && at > 60 && at > duration() - 10) { P.plays = was; keepPlace(); return; }
  if (onIphone() && video.webkitCurrentPlaybackTargetIsWireless) showFallback('The TV couldn’t play it', 'Screen Mirroring, in Control Centre, shows it there too.', true);
  else if (why) showFallback('It couldn’t be read', why, true);
  // It may have thought it could.
  else if (was && P.info.converts && !P.convert) { convertIt(); load(at); }
  else if (was && inApp() && await playOld(at)) return;
  else showFallback(browserName() + ' couldn’t play it', 'Another app may know the format.', true);
});
const browserName = () => (inApp() ? 'This app' : 'This browser');
// An album plays through.
video.addEventListener('ended', () => {
  if (P.info && P.info.live) { fellOff(); return; }
  keepPlace();
  if (songOver()) return;
  const next = P.files[P.files.indexOf(thisFile()) + 1];
  if (P.info && !P.info.video && next) playFile(next.file); else onEnded.forEach((hear) => hear());
});

const dragged = () => ($('p-seek').value / 1000) * duration();
$('p-seek').addEventListener('input', () => { P.seeking = true; showTime(dragged()); });
$('p-seek').addEventListener('change', () => { P.seeking = false; seekTo(dragged()); });

function seekTo(t) {
  if (!P.plays || P.info.live) return;
  const d = duration();
  wentTo(t);
  t = Math.max(0, d ? Math.min(t, d - 0.5) : t);
  if (P.whole) { video.currentTime = t; return; }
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

// Has it pause, which the browser may also do by itself.
let halted = 0;
function halt() {
  halted = performance.now();
  video.pause();
}
function playPause() {
  if (!P.plays) return;
  // Live goes on from now, and not from where it was left.
  if (P.info.live && video.paused) { tuneIn(); return; }
  if (video.ended) seekTo(0);
  if (video.paused) video.play().catch(() => {}); else halt();
}
$('p-play').addEventListener('click', playPause);
$('p-audio').addEventListener('change', (e) => { P.audio = +e.target.value; if (P.soft) P.soft.soft.listen(P.audio); else load(now()); });

function showVolume() {
  const v = video.muted ? 0 : video.volume;
  setIcon($('p-mute').firstElementChild, v ? 'volume' : 'muted');
  $('p-mute').setAttribute('aria-pressed', String(!v));
  $('p-volume').value = String(v);
  $('p-loud').style.width = 'calc(30px + (100% - 30px) * ' + v + ')';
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
  else if (!P.soft && video.webkitEnterFullscreen) video.webkitEnterFullscreen();   // an iPhone has its own player for that
}
$('p-full').addEventListener('click', fullScreen);
document.addEventListener('fullscreenchange', () => {
  const on = !!document.fullscreenElement;
  setIcon($('p-full').firstElementChild, on ? 'shrink' : 'full');
  $('p-full').title = on ? 'Leave full screen' : 'Full screen';
  $('p-full').setAttribute('aria-label', $('p-full').title);
});
$('p-close').addEventListener('click', closeLayer);

// The controls lie over the picture, and go once nothing has moved for a
// few seconds. A click plays and pauses; a finger only brings them back or
// sends them away.
let quietTimer = 0, finger = false, byKey = false;
function stir() {
  clearTimeout(quietTimer);
  $('player').classList.remove('hushed');
  quietTimer = setTimeout(hush, document.activeElement.tagName === 'SELECT' ? 10000 : 3000);
}
function hush() {
  if (video.paused || !P.info || !P.info.video || !$('p-fallback').hidden || !$('p-wait').hidden) return;
  if (!finger && $('player').querySelector('.p-head > :hover, .p-keys .rb:hover, .p-bar:hover')) stir();
  else $('player').classList.add('hushed');
}
$('player').addEventListener('pointermove', (e) => { if (e.pointerType === 'mouse') { finger = false; stir(); } });
$('player').addEventListener('pointerdown', (e) => {
  finger = e.pointerType !== 'mouse';
  byKey = false;
  if (!finger || !$('p-stage').contains(e.target)) stir();
});
$('p-stage').addEventListener('click', () => {
  if (!finger) playPause();
  else if ($('player').classList.contains('hushed') || !P.info || !P.info.video) stir();
  else $('player').classList.add('hushed');
});
$('p-stage').addEventListener('dblclick', () => { if (!finger) fullScreen(); });
// Once something was clicked, the space bar is for pausing again.
const letGo = (e) => { if (!byKey && e.target.closest('.p-head, .p-keys, .p-bar')) $('player').focus({ preventScroll: true }); };
$('player').addEventListener('click', (e) => { if (e.target.closest('button')) letGo(e); });
$('player').addEventListener('change', letGo);

document.addEventListener('keydown', (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey || asking()) return;
  const typed = inField(e.target);
  if (!$('player').hidden) {
    byKey = true;
    stir();
    if (e.key === 'Escape') closeLayer();
    if (typed || !$('p-fallback').hidden) return;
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
    if (layers.length) closeLayer();
    else if (typed && e.target.closest('.find')) endSearch(e.target.closest('.find'));
    else if (typed && here.view !== 'new') e.target.blur();
    else if (here.view === 'new') goBack();
    else if (here.name && here.at.length > 1) goOut();
    else if (here.view === 'downloads' ? D.id : here.at.length > 1) goUp();
  } else if (e.key === '/' && !typed && $('menu').hidden) {
    if (here.view === 'watch') { e.preventDefault(); openFind(); return; }
    const box = [$('job-filter'), $('browse-filter')].find((b) => !b.closest('.tools').hidden && !b.closest('.find').hidden);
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
  if (P.soft) { showCues(); return; }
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
  const t = now(), on = P.soft ? (P.cues || []).filter((c) => c.start <= t && c.end > t).map((c) => new VTTCue(c.start, c.end, c.text)) : [...((subTrack && subTrack.activeCues) || [])];
  $('p-cues').replaceChildren(...on.map((c) => el('p', {}, el('span', {}, c.getCueAsHTML()))));
}
video.addEventListener('timeupdate', () => { if (P.soft && (P.cues || $('p-cues').firstChild)) showCues(); });
// An iPhone's own player shows them only if they're the browser's to draw.
video.addEventListener('webkitbeginfullscreen', () => { if (P.cues) subTrack.mode = 'showing'; });
video.addEventListener('webkitendfullscreen', () => { if (P.cues) subTrack.mode = 'hidden'; });

// They stay at the foot of the picture, which may end well above that of
// the screen.
function placeCues() {
  const { clientWidth: w, clientHeight: h } = $('p-stage');
  const tall = video.videoWidth ? (w * video.videoHeight) / video.videoWidth : h;
  $('p-cues').style.setProperty('--below', Math.max(0, (h - tall) / 2) + 'px');
}
video.addEventListener('resize', placeCues);
if (window.ResizeObserver) new ResizeObserver(placeCues).observe($('p-stage'));

// ---------- playing it elsewhere ----------

$('p-ext').addEventListener('click', () => {
  if (!$('p-fallback').hidden) return;
  if (onIphone()) { halt(); shareFiles([playedFile()]); return; }
  playAside('Play it in another app', '');
});
// Over a film that can be gone back to.
function playAside(title, why) {
  if (!$('p-fallback').hidden) return;
  openLayer(() => {
    // It may have stopped playing here since.
    if (P.plays) { $('p-fallback').hidden = true; $('player').classList.remove('aside'); stir(); }
  });
  showFallback(title, why, true);
}

// What's being played as a file where godl is, or "" if it's on its way or
// somewhere else.
function playedFile() {
  if (P.info && P.info.path) return P.info.path;
  const j = P.req && P.req.job && state.jobs.get(P.req.job), file = P.info && P.info.file;
  if (!j || !ready(j) || !file || j.unpacked) return '';
  // Windows' own dialogs take only its own strokes.
  return j.type === 'url' ? j.output : /^([a-z]:)?\\/i.test(j.output) ? j.output + '\\' + file.replace(/\//g, '\\') : j.output + '/' + file;
}
// The file itself, for another app on this device. That app can go anywhere
// in it at once, finds the subtitles beside it, and needs no godl.
function fileWays(path) {
  const back = P.plays ? el('div', { class: 'acts' }, button('Back to the video', 'back', closeLayer)) : null;
  return (inApp() ? [el('div', { class: 'acts' }, button('Choose an app', 'open', () => openFile(path), 'cta')), el('p', { text: 'It gets the file itself, so it plays without godl too.' }), back]
    : [el('p', { text: 'It’s on this computer. In VLC, choose Open File and paste this:' }), copyWell(path, 'Where the file is'), back]).filter(Boolean);
}
// Something to be copied, with the button for it.
function copyWell(text, label) {
  const box = el('input', { type: 'text', readonly: true, value: text, 'aria-label': label });
  const copy = button('Copy', '', async () => {
    if (await copyText(text)) copy.textContent = 'Copied';
    else { box.focus(); box.setSelectionRange(0, text.length); copy.textContent = 'Press Copy'; }
    setTimeout(() => (copy.textContent = 'Copy'), 1800);
  });
  return el('div', { class: 'well p-link' }, box, copy);
}
// iOS stops godl once another app is in front, so nothing can play from it
// there: the other app has to be given the file.
function iphoneWays() {
  const path = playedFile(), { req } = P;
  if (path) return [el('div', { class: 'acts' }, button('Open in…', 'share', () => shareFiles([path]), 'cta'))];
  if (req.kind === 'job') return [el('p', { text: 'Once all of it is here, you can open it there.' })];
  if (req.kind !== 'webdav') return [];
  return [el('p', { text: 'Download it first, and then open it there.' }), el('div', { class: 'acts' }, button('Download it', 'download', async () => {
    try {
      const r = await api('POST', 'api/webdav/download', { conn: req.conn, paths: [req.path], output: '' });
      if (r.failed.length) throw new Error(r.failed[0].error);
      toast('Download started');
    } catch (err) { sorry(err); }
  }, 'cta'))];
}

// Takes the place of the picture: why there's none, if there isn't, and
// what else can be done if it did open.
async function showFallback(title, why, links) {
  const id = P.id, { android } = state.info;
  halt();
  playerWait('');
  $('p-reason').textContent = title;
  $('p-why').textContent = why;
  $('p-links').replaceChildren();
  $('p-fallback').hidden = false;
  $('player').classList.add('aside');
  $('player').classList.remove('hushed');
  if (!links) return;
  if (onIphone()) {
    $('p-links').replaceChildren(...iphoneWays(), ...(P.plays ? [el('div', { class: 'acts' }, button('Back to the video', 'back', closeLayer))] : []));
    return;
  }
  // Not for a page that's open on another device.
  const path = /^(localhost|127\.[\d.]+|\[::1\])$/i.test(location.hostname) ? playedFile() : '';
  if (path) { $('p-links').replaceChildren(...fileWays(path)); return; }
  let r;
  try {
    r = await api('POST', 'api/play/' + id + '/link');
  } catch (err) {
    if (P.id === id) $('p-links').replaceChildren(el('p', { text: err.message }));
    return;
  }
  if (P.id !== id) return;
  const url = location.origin + r.stream;
  // On a phone it goes straight to an app. VLC's link does nothing if VLC
  // isn't installed, so it's offered beside the address, never instead.
  const first = android ? button('Choose an app', 'open', () => openFile(url), 'cta')
    : isPhone() ? el('a', { class: 'cta', href: 'vlc://' + url }, icon('open'), 'Open in VLC') : null;
  const rest = [
    r.live ? null : !r.download ? button('Download it with godl', 'download', saveLink)
      : !android ? el('a', { class: 'chip', href: r.download, download: '' }, icon('download'), 'Save it on this device') : null,
    P.plays ? button('Back to the video', 'back', closeLayer) : null,
  ].filter(Boolean);
  $('p-links').replaceChildren(...[
    first && el('div', { class: 'acts' }, first),
    el('p', { text: 'This address plays it in any app that opens one. In VLC, that’s Open Network Stream.' }),
    copyWell(url, 'Address for other apps'),
    el('p', { class: 'hint', text: (r.remote ? 'It has every audio language, and works' : 'It works') + ' for 12 hours, on any device that can reach this page.' }),
    rest.length && el('div', { class: 'acts' }, ...rest),
  ].filter(Boolean));
}

const isPhone = () => /iPhone|iPad|iPod|Android/i.test(navigator.userAgent) || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);

async function saveLink() {
  try {
    const r = await api('POST', 'api/jobs', { type: 'social', links: [P.req.link] });
    if (r.failed.length) throw new Error(r.failed[0].error);
    toast('Download started');
  } catch (err) { sorry(err); }
}

// ---------- start ----------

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
  page.append(ta);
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

async function init() {
  try {
    state.info = await api('GET', 'api/state');
  } catch (err) { if ($('banner').hidden) banner(err.message); return; }
  const { version, share } = state.info;
  page.classList.toggle('app', inApp());
  page.classList.toggle('ios', onIphone());
  if (onIphone()) {
    document.querySelector('[data-kind=social]').hidden = true;
    $('p-ext').title = 'Open in another app';
    $('p-ext').setAttribute('aria-label', $('p-ext').title);
    // By type, iOS may not let one choose such files at all.
    for (const input of document.querySelectorAll('[type=file]')) input.removeAttribute('accept');
  }
  const where = inApp() ? 'this ' + thisThing() : 'the computer godl runs on';
  document.querySelectorAll('.where').forEach((n) => (n.textContent = where));
  $('version').textContent = version;
  $('paste').hidden = !inApp() && !(navigator.clipboard && navigator.clipboard.readText && window.isSecureContext);
  $('new-browser').value = prefs.watchCookies || '';
  applyShare(share);
  renderShareForm();
  renderNew();
  renderUpdate();
  onStart.forEach((hear) => hear(state.info));
  show();
  connectFeed();
}
// Once the other scripts are there.
document.addEventListener('DOMContentLoaded', init);
