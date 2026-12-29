// TV channels from one’s own playlist: a few of them on Watch, or on a
// computer the programme guide, the page with all of them, adding a list,
// and what the player shows of one. What's in app.js is known here.
'use strict';

const tv = {
  all: null,       // what "api/tv" says: the lists, groups and a few channels
  which: {},       // the channels on show: {q, group, starred}
  timer: 0, wide: window.matchMedia('(min-width: 1100px)'),
  ahead: 0,        // how many hours ahead the guide is
  now: null,       // the channel in the player
  tries: 0, again: 0, still: [0, 0], ran: false,
};
const HALF = 1800, GUIDE_HOURS = 3;
const seconds = () => Date.now() / 1000;
const tvClock = new Intl.DateTimeFormat(undefined, { hour: 'numeric', minute: '2-digit' });
const timeOf = (t) => tvClock.format(new Date(t * 1000));
const query = (o) => Object.entries(o).filter(([, v]) => v).map(([k, v]) => k + '=' + encodeURIComponent(v === true ? 1 : v)).join('&');
const manyChannels = (n) => n.toLocaleString() + (n === 1 ? ' channel' : ' channels');

// ---------- a channel ----------

const TV_COLOURS = ['#0c8c46', '#c4161c', '#0b7f8f', '#825a00', '#3c5ac8', '#aa2882', '#6e46c8', '#5a6c86'];
function tvLogo(c) {
  const box = el('span', { class: 'tv-logo', 'aria-hidden': 'true' });
  const letter = () => {
    box.classList.remove('has');
    box.style.setProperty('--c', TV_COLOURS[[...c.name].reduce((n, x) => (n * 31 + x.codePointAt(0)) % 997, 7) % TV_COLOURS.length]);
    box.replaceChildren((c.name.match(/[\p{L}\p{N}]/u) || ['?'])[0].toUpperCase());
  };
  if (!c.logo) { letter(); return box; }
  box.classList.add('has');
  box.append(el('img', { src: 'api/tv/logo/' + c.id, alt: '', loading: 'lazy', onerror: letter }));
  return box;
}

// What's on now, and what's next.
const isOn = (s, at = seconds()) => s.start <= at && s.end > at;
const onNow = (c) => (c.shows || []).find((s) => isOn(s));
const onNext = (c) => (c.shows || []).find((s) => s.start > seconds());
const thenLine = (c) => (onNext(c) ? 'then ' + onNext(c).title : '');
function howFar(s) {
  const line = el('span', { class: 'on-air', 'aria-hidden': 'true' }, el('i'));
  line.firstChild.style.width = Math.min(100, Math.max(0, ((seconds() - s.start) / (s.end - s.start)) * 100)).toFixed(1) + '%';
  return line;
}

function starButton(c) {
  const b = el('button', { type: 'button', class: 'rb tv-star' }, icon('star'));
  const show = () => {
    setIcon(b.firstChild, c.starred ? 'starred' : 'star');
    b.setAttribute('aria-pressed', String(c.starred));
    b.title = c.starred ? 'Remove from favourites' : 'Add to favourites';
    b.setAttribute('aria-label', b.title + ': ' + c.name);
  };
  b.addEventListener('click', async () => {
    c.starred = !c.starred;
    show();
    try {
      await api('POST', 'api/tv/channels/' + c.id + '/star', { on: c.starred });
      if (tv.all) tv.all.starred += c.starred ? 1 : -1;
      showChips();
    } catch (err) { c.starred = !c.starred; show(); sorry(err); }
  });
  show();
  return b;
}

// Of a few the programme says more than the channel; in a long list one
// looks for the channel.
function channelRow(c, which, byShow, end) {
  const s = onNow(c), title = byShow && s ? s.title : c.name;
  const more = byShow && s ? [c.name, thenLine(c)].filter(Boolean).join(' · ') : s ? s.title : c.group;
  return el('li', { class: 'row tv-row' }, tvLogo(c),
    el('button', { type: 'button', class: 'x', onclick: () => openChannel(c, which) }, el('b', { text: title }), more ? el('span', { text: more }) : null, s ? howFar(s) : null),
    end || starButton(c));
}

// All that fit `which`, more of them whenever the end comes near. `draw`
// makes the nodes of a channel, and `span` is what's asked for of the guide.
function tvPages(box, which, draw, span, none) {
  let had = 0, total = 1, busy = false, over = false;
  const end = el(box.tagName === 'UL' ? 'li' : 'div', { class: 'goes-on', 'aria-hidden': 'true' });
  box.replaceChildren(end);
  const more = async () => {
    if (busy || over || had >= total) return;
    busy = true;
    try {
      const r = await api('GET', 'api/tv/channels?' + query(Object.assign({ skip: had, n: 60 }, which, span)));
      if (over) return;
      total = r.total;
      had += r.channels.length;
      if (!r.channels.length) total = had;
      for (const c of r.channels) end.before(draw(c));
      if (!had) end.before(none);
    } catch (err) { total = had; if (!over) sorry(err); }
    busy = false;
    end.hidden = had >= total;
    seen.unobserve(end);
    if (!end.hidden && !over) seen.observe(end);
  };
  const seen = new IntersectionObserver((e) => { if (e[e.length - 1].isIntersecting) more(); }, { rootMargin: '600px' });
  seen.observe(end);
  return () => { over = true; seen.disconnect(); };
}
let endPages = () => {};

// ---------- which ones ----------

function tvGroups() {
  const all = tv.all;
  return [...(all.starred ? [['*', 'Favourites']] : []), ['', 'All'], ...all.groups.map(([g]) => [g, g])];
}
function showGroup(group) {
  prefs.tvGroup = group;
  savePrefs();
  tv.which = Object.assign({}, tv.which, { group: group === '*' ? '' : group, starred: group === '*' });
}
const groupNow = () => (tv.which.starred ? '*' : tv.which.group || '');
// The one last looked at, if it's still there.
function firstGroup() {
  const all = tvGroups().map(([g]) => g);
  showGroup(all.includes(prefs.tvGroup) ? prefs.tvGroup : all[0]);
}

const tvChips = el('div', { class: 'chips scroll tv-chips', 'aria-label': 'Which channels' });
function showChips() {
  if (!tv.all) return;
  const list = tvGroups();
  choices(tvChips, list, groupNow(), (g) => { showGroup(g); showChips(); drawChannels(); });
  const first = tvChips.firstChild;
  if (list[0][0] === '*' && !first.querySelector('.i')) first.prepend(icon('starred'));
}

const tvSearch = el('input', { type: 'search', spellcheck: 'false', autocapitalize: 'off' });
const tvFind = el('label', { class: 'gl tv-find' }, icon('search'), tvSearch);
let typing_ = 0;
tvSearch.addEventListener('input', () => {
  clearTimeout(typing_);
  typing_ = setTimeout(() => {
    tv.which = Object.assign({}, tv.which, { q: tvSearch.value.trim() });
    drawChannels();
  }, 200);
});
function showSearch() {
  tvSearch.placeholder = 'Search ' + manyChannels(tv.all.total);
  tvSearch.setAttribute('aria-label', tvSearch.placeholder);
}
// Someone who types a name wants it from wherever it is.
const wanted = () => (tv.which.q ? { q: tv.which.q } : tv.which);

const onHome = () => here.view === 'watch' && here.name === '';
const onList = () => here.view === 'watch' && here.name === 'channels';
function drawChannels() {
  endPages();
  if (onList()) {
    const which = wanted();
    endPages = tvPages($('tv-list'), which, (c) => channelRow(c, which), {}, el('li', { class: 'none', text: which.q ? 'No channel is called that.' : 'No channels here.' }));
    showFoot();
  } else if (onHome() && tv.wide.matches && tv.all && tv.all.lists.length) drawGuide();
}
function showFoot() {
  const names = tv.all.lists.map((l) => '“' + l.name + '”').join(' and ');
  $('tv-foot').textContent = 'From ' + names + '.' + (tv.all.lists.some((l) => l.guide) ? ' The line under each shows how far its programme is.' : '') + (onIphone() ? ' The iPhone app can’t record TV yet.' : '');
}

// ---------- the guide, on a computer ----------

const tvGuide = el('div', { class: 'gl', id: 'tv-guide' });
function drawGuide() {
  const from = Math.floor(seconds() / HALF) * HALF + tv.ahead * 3600, long = GUIDE_HOURS * 3600, which = wanted();
  const left = (t) => Math.min(100, Math.max(0, ((t - from) / long) * 100));
  const day = new Date(from * 1000), today = day.toDateString() === new Date().toDateString();
  const turn = (by) => { tv.ahead = Math.min(45, Math.max(0, tv.ahead + by)); drawGuide(); };
  const later = round('Later', 'next', () => turn(GUIDE_HOURS)), earlier = round('Earlier', 'back', () => turn(-GUIDE_HOURS));
  later.disabled = tv.ahead >= 45;
  earlier.disabled = !tv.ahead;
  const times = el('div', { class: 'tv-times n' });
  for (let i = 0; i < GUIDE_HOURS * 2; i++) {
    const t = el('span', { text: timeOf(from + i * HALF) });
    t.style.left = (i / (GUIDE_HOURS * 2)) * 100 + '%';
    times.append(t);
  }
  const head = el('div', { class: 'tv-line tv-top' }, el('b', { class: 'tv-who', text: today ? 'Today' : day.toLocaleDateString(undefined, { weekday: 'long' }) }), times, el('span', { class: 'tv-turn' }, earlier, later));
  const rows = el('div', { class: 'tv-rows' });
  tvGuide.replaceChildren(head, rows);

  const cell = (c, s) => {
    const on = isOn(s), a = left(s.start), z = left(s.end);
    const n = el(on ? 'button' : 'div', { type: on ? 'button' : null, class: 'well tv-cell' + (on ? ' on' : ''), title: [s.title, timeOf(s.start) + ' to ' + timeOf(s.end), s.about].filter(Boolean).join('\n') }, el('span', { text: s.title }));
    n.style.left = a + '%';
    n.style.width = 'calc(' + (z - a) + '% - 7px)';
    if (on) {
      const gone = el('i');
      gone.style.width = Math.min(100, ((left(seconds()) - a) / (z - a)) * 100) + '%';
      n.prepend(gone);
      n.addEventListener('click', () => openChannel(c, which));
    }
    return n;
  };
  const line = (c) => {
    const shows = c.shows.filter((s) => left(s.end) - left(s.start) > 0.6);
    const across = el('div', { class: 'tv-across' }, ...shows.map((s) => cell(c, s)));
    if (!shows.length) across.append(el('p', { text: 'No programme guide for this one' }));
    return el('div', { class: 'tv-line' }, el('button', { type: 'button', class: 'tv-who', title: 'Watch ' + c.name, onclick: () => openChannel(c, which) }, tvLogo(c), el('b', { text: c.name })), across, starButton(c));
  };
  endPages();
  endPages = tvPages(rows, which, line, { from, hours: GUIDE_HOURS }, el('p', { class: 'none', text: which.q ? 'No channel is called that.' : 'No channels here.' }));
}

// ---------- Watch ----------

async function loadTv() {
  clearTimeout(tv.timer);
  const first = !tv.all;
  try { tv.all = await api('GET', 'api/tv'); } catch (err) { if (first) sorry(err); return; }
  if (here.view !== 'watch') return;
  const busy = tv.all.lists.some((l) => l.busy), lists = JSON.stringify(tv.all.lists.map((l) => [l.id, l.updated, l.guide, l.channels, l.busy]));
  const other = tv.lists !== lists;
  tv.lists = lists;
  if (tv.all.lists.length && !tvGroups().some(([g]) => g === groupNow()) || first) { if (tv.all.lists.length) firstGroup(); }
  if (onHome()) drawHome(other);
  if (onList()) { if (!tv.all.lists.length) { go('#watch', true); return; } showSearch(); showChips(); if (other) drawChannels(); }
  renderHead();
  // Until a guide is in, and then as programmes go on.
  tv.timer = setTimeout(loadTv, busy ? 2000 : 60000);
}

function bigCard(c) {
  const s = onNow(c);
  return el('button', { type: 'button', class: 'pic tv-big', onclick: () => openChannel(c, {}) },
    c.logo ? el('img', { class: 'tv-glow', src: 'api/tv/logo/' + c.id, alt: '', onerror: (e) => e.target.remove() }) : null,
    el('span', { class: 'tv-live', text: 'Live' }),
    el('span', { class: 'tv-says' }, tvLogo(c), el('span', { class: 'x' }, el('b', { text: s ? s.title : c.name }), el('span', { text: s ? c.name + ' · until ' + timeOf(s.end) : c.group || 'On now' }))));
}

function drawHome(other) {
  const box = $('watch-live'), all = tv.all;
  if (!all.lists.length) {
    endPages();
    box.replaceChildren(el('section', { class: 'gl card none' }, el('h2', { text: 'Your TV channels' }),
      el('p', { text: 'Watch live TV with the playlist or login from your TV provider. godl comes without channels of its own.' }), button('Add TV channels', 'tv', () => go('#watch/add'), 'cta')));
    return;
  }
  if (tv.wide.matches) {
    if (!tvGuide.isConnected) { box.replaceChildren(tvGuide); other = true; }
    showSearch();
    showChips();
    if (other || !tv.ahead) { if (!tvGuide.contains(document.activeElement) || other) drawGuide(); }
    return;
  }
  endPages();
  const [first, ...rest] = all.picks, wait = all.lists.find((l) => l.busy === 'guide' && !l.guide);
  box.replaceChildren(...[bigCard(first),
    el('h2', { class: 'over' }, 'TV channels', el('a', { href: '#watch/channels', text: 'All ' + all.total.toLocaleString() })),
    rest.length ? el('ul', { class: 'gl rows tv-few' }, ...rest.slice(0, window.innerWidth < 700 ? 2 : 6).map((c) => channelRow(c, {}, true, round('Watch ' + c.name, 'play', () => openChannel(c, {}))))) : null,
    wait ? el('p', { class: 'tv-foot', text: 'Getting the programme guide…' }) : null].filter(Boolean));
}

const addButton = () => round('Add TV channels', 'plus', () => go('#watch/add'), 'gl');
addPage('watch', '', {
  tools() {
    if (!tv.all || !tv.all.lists.length) return [addButton()];
    if (!tv.wide.matches) return [round('Search the TV channels', 'search', () => { go('#watch/channels'); setTimeout(() => tvSearch.focus(), 100); }, 'gl'), addButton()];
    return [tvChips, tvFind, moreButton(), addButton()];
  },
  open: loadTv,
  close() { clearTimeout(tv.timer); endPages(); tv.lists = ''; },
});
tv.wide.addListener(() => { tv.lists = ''; if (here.view === 'watch' && !here.name) { $('watch-live').replaceChildren(); loadTv(); } });

const moreButton = () => {
  const b = round('Your lists', 'more', () => openMenu(b, tv.all.lists.reduce((all, l) => all.concat([
    l.name + ' · ' + manyChannels(l.channels) + (l.error || l.guide_error ? '. ' + (l.error ? 'Last time it couldn’t be read: ' + l.error : 'No programme guide: ' + l.guide_error) : ''),
    { text: 'Read it again', icon: 'retry', do: async () => { try { await api('POST', 'api/tv/lists/' + l.id + '/refresh', {}); toast('Reading “' + l.name + '” again'); loadTv(); } catch (err) { sorry(err); } } },
    { text: 'Remove', icon: 'trash', do: () => dropList(l) },
  ]), [])), 'gl');
  b.setAttribute('aria-haspopup', 'menu');
  return b;
};
async function dropList(l) {
  if (!(await ask('Remove “' + l.name + '”?', 'Its channels and your favourites among them go from godl.' + (onIphone() ? '' : ' What you recorded stays.'), [['Remove', true, 'cta']]))) return;
  try { await api('DELETE', 'api/tv/lists/' + l.id); toast('Removed'); tv.lists = ''; tv.which = {}; loadTv(); } catch (err) { sorry(err); }
}

addPage('watch', 'channels', {
  title: 'TV channels',
  tools: () => (tv.all && tv.all.lists.length ? [moreButton()] : []),
  open() {
    $('tv-tools').replaceChildren(tvFind, tvChips);
    tv.lists = '';
    loadTv();
  },
  close() {
    clearTimeout(tv.timer);
    endPages();
    $('tv-list').replaceChildren();
    tvSearch.value = '';
    tv.which = Object.assign({}, tv.which, { q: '' });
    tv.lists = '';
  },
});

// ---------- adding a list ----------

let tvHow = 'link';
function showHow(how) {
  tvHow = how;
  choices($('tv-how'), [['link', 'Link'], ['file', 'File'], ['login', 'Login']], how, showHow);
  [...$('tv-how').children].forEach((b, i) => { if (!b.querySelector('.i')) b.prepend(icon(['link', 'upload', 'person'][i])); });
  for (const n of $('tv-form').querySelectorAll('[data-how]')) n.hidden = n.dataset.how !== how;
  say($('tv-msg'), '');
}
addPage('watch', 'add', { title: 'Add TV channels', open() { showHow(tvHow); } });
$('tv-file').addEventListener('change', () => { const f = $('tv-file').files[0]; $('tv-file-name').textContent = f ? f.name : 'Choose an .m3u file'; });

async function sendList(file) {
  const q = query({ name: field('tv-name'), guide: field('tv-epg') });
  return api('POST', 'api/tv/lists/file?' + q, file, true);
}
$('tv-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const msg = $('tv-msg'), address = field(tvHow === 'login' ? 'tv-server' : 'tv-link'), file = $('tv-file').files[0];
  if (tvHow === 'file' ? !file : !address) { say(msg, { link: 'Paste the link to your playlist first.', file: 'Choose the file first.', login: 'Type the server’s address first.' }[tvHow], 'err'); return; }
  $('tv-add').disabled = true;
  say(msg, 'Reading the channels…');
  try {
    if (tvHow === 'file') await sendList(file);
    else await api('POST', 'api/tv/lists', Object.assign({ address, name: field('tv-name'), guide: field('tv-epg') }, tvHow === 'login' ? { username: field('tv-user'), password: $('tv-pass').value } : {}));
    $('tv-form').reset();
    $('tv-file-name').textContent = 'Choose an .m3u file';
    say(msg, '');
    tv.lists = '';
    tv.all = null;
    goUp('#watch');
    toast('Your channels are here');
  } catch (err) { say(msg, err.message, 'err'); }
  $('tv-add').disabled = false;
});
// A playlist may be dropped anywhere, like a torrent.
document.addEventListener('drop', async (e) => {
  const file = [...e.dataTransfer.files].find((f) => /\.m3u8?$/i.test(f.name));
  if (!file) return;
  e.preventDefault();
  e.stopPropagation();
  $('dropzone').hidden = true;
  try {
    await api('POST', 'api/tv/lists/file?' + query({ name: file.name.replace(/\.m3u8?$/i, '') }), file, true);
    toast('Your channels are here');
    tv.lists = '';
    tv.all = null;
    if (here.hash === '#watch') loadTv(); else go('#watch');
  } catch (err) { sorry(err); }
}, true);

// ---------- in the player ----------

const pLive = el('span', { class: 'tv-live p-tv', text: 'Live' });
const pList = round('Channels', 'list', () => openSide(), 'gl p-tv');
const pPrev = round('Previous channel', 'before', () => stepChannel('prev'), 'gl p-tv'), pNext = round('Next channel', 'after', () => stepChannel('next'), 'gl p-tv');
const pLogo = el('span', { class: 'p-logo' }), pOn = el('b'), pTimes = el('span'), pFar = el('span', { class: 'on-air' }, el('i'));
const pRecord = el('button', { type: 'button', class: 'chip tv-rec not-ios', 'aria-pressed': 'false', onclick: () => record() }, el('i', { 'aria-hidden': 'true' }), el('span', { text: 'Record' }));
const pSound = round('Mute', 'volume', () => $('p-mute').click());
const pSmall = round('In a small window', 'small', () => $('p-small').click());
const pWide = round('Full screen', 'full', () => fullScreen(), 'tv-full');
const pBar = el('div', { class: 'gl p-bar tv-bar p-tv' }, pLogo, el('div', { class: 'tv-show' }, pOn, pTimes, pFar), pRecord, pSound, pSmall, pWide);
const pSide = el('div', { class: 'gl tv-side', hidden: true }, el('header', {}, el('h2', { text: 'Channels' }), round('Close', 'close', () => closeLayer(), 'well')), el('ul', { class: 'rows' }));
$('p-title').after(pLive);
$('p-cast').after(pList);
$('p-play').before(pPrev);
$('p-play').after(pNext);
$('p-bar').after(pBar, pSide);
video.addEventListener('volumechange', () => {
  const off = video.muted || !video.volume;
  setIcon(pSound.firstChild, off ? 'muted' : 'volume');
  pSound.setAttribute('aria-pressed', String(off));
});

// Safari plays a stream without an end only as HLS, which it reads itself.
const readsHls = () => onIphone() || /Apple/.test(navigator.vendor) && video.canPlayType('application/vnd.apple.mpegurl') !== '';

function openChannel(c, which) {
  if (which) tv.playing = which;
  tv.now = c;
  Object.assign(tv, { tries: 0, ran: false });
  clearTimeout(tv.again);
  const req = { kind: 'channel', channel: c.id, hls: readsHls() };
  if ($('player').hidden) openPlayer(req, c.name);
  else {
    P.req = req;
    $('p-title').textContent = c.name;
    startSession();
  }
  showChannel();
  loadChannel();
}
// What's on may have changed, and so may whether it's being recorded.
async function loadChannel() {
  const id = tv.now.id;
  try {
    const c = await api('GET', 'api/tv/channels/' + id);
    if (isTuned() && tv.now.id === id) { tv.now = c; showChannel(); }
  } catch { /* the picture is what matters */ }
}
const isTuned = () => !!P.req && P.req.kind === 'channel';
setInterval(() => { if (isTuned() && !document.hidden) loadChannel(); }, 60000);

function showChannel() {
  const c = tv.now, s = onNow(c);
  if (pLogo.of !== c.id) { pLogo.of = c.id; pLogo.replaceChildren(tvLogo(c)); }
  pOn.textContent = s ? s.title : c.name;
  pOn.title = s ? [s.title, s.about].filter(Boolean).join('\n') : '';
  pTimes.textContent = s ? [timeOf(s.start) + ' to ' + timeOf(s.end), thenLine(c)].filter(Boolean).join(' · ') : c.group;
  pFar.hidden = !s;
  if (s) pFar.firstChild.style.width = ((seconds() - s.start) / (s.end - s.start)) * 100 + '%';
  pRecord.setAttribute('aria-pressed', String(!!c.recording));
  pRecord.lastChild.textContent = c.recording ? 'Recording' : 'Record';
  pRecord.title = c.recording ? 'Stop recording' : s ? 'Record until ' + timeOf(s.end) : 'Record until you stop it';
}

let stepping = 0;
async function stepChannel(dir) {
  const n = ++stepping;
  try {
    const c = await api('GET', 'api/tv/channels/' + tv.now.id + '?' + query(Object.assign({ dir }, tv.playing)));
    if (n === stepping && isTuned()) openChannel(c);
  } catch (err) { sorry(err); }
}

async function record() {
  const c = tv.now, job = c.recording;
  try {
    if (job) {
      await api('POST', 'api/jobs/action', { ids: [job], action: 'pause' });
      c.recording = null;
      toast('Recorded. It’s in Downloads.');
    } else {
      const s = onNow(c), r = await api('POST', 'api/tv/record', { channel: c.id, programme: !!s });
      c.recording = r.job;
      toast(r.until ? 'Recording until ' + timeOf(r.until) : 'Recording until you stop it');
    }
  } catch (err) { sorry(err); }
  if (isTuned() && tv.now === c) showChannel();
}
onFeed.push((data) => {
  // It ends by itself with the programme, and may be stopped in Downloads.
  const c = isTuned() && tv.now, j = c && c.recording && (data.jobs || []).find((x) => x.id === c.recording);
  if (j && j.status !== 'active' && j.status !== 'queued') { c.recording = null; showChannel(); }
});

// The other channels, over the picture.
function openSide() {
  const list = pSide.querySelector('ul'), which = tv.playing || {};
  const end = tvPages(list, which, (c) => {
    const row = channelRow(c, which);
    if (c.id === tv.now.id) row.setAttribute('aria-current', 'true');
    row.querySelector('.x').addEventListener('click', () => closeLayer());
    return row;
  }, {}, el('li', { class: 'none', text: 'No channels here.' }));
  pSide.hidden = false;
  $('player').classList.add('sided');
  openLayer(() => { end(); pSide.hidden = true; $('player').classList.remove('sided'); pList.focus({ preventScroll: true }); });
}

// ---------- keeping it going ----------

// Called by app.js once a channel is open, and to begin it again.
function tuneIn() {
  if (!tv.now || tv.now.id !== P.req.channel) {
    // Back from the TV, perhaps long after.
    Object.assign(tv, { now: { id: P.req.channel, name: $('p-title').textContent, group: '', shows: [] }, tries: 0, ran: false });
    showChannel();
    loadChannel();
  }
  P.plays = true;
  tv.still = [-1, seconds()];
  playerWait('Loading…');
  video.src = P.info.hls ? P.info.hls.slice(1) : 'api/play/' + P.id + '/stream?audio=' + P.audio + '&n=' + Date.now();
  video.play().catch(() => {});
}
// Live TV breaks off now and then, and is back in a moment.
async function fellOff() {
  if (!isTuned() || !P.id || !P.plays) return;
  const id = P.id, src = video.getAttribute('src');
  if (!tv.ran || tv.tries >= 8) {
    // It never came, or it's gone for good. Asking may tell why.
    P.plays = false;
    let why = '';
    try {
      const stop = new AbortController(), resp = await fetch(src, { signal: stop.signal });
      if (!resp.ok) why = (await resp.json().catch(() => ({}))).error || 'The channel doesn’t send anything right now.';
      stop.abort();
    } catch (err) { why = err.message; }
    if (P.id !== id) return;
    if (tv.ran) showFallback('The channel has stopped', why || 'It may be back later.');
    else if (why) showFallback('It isn’t on right now', why);
    else showFallback(browserName() + ' couldn’t play it', 'Another app may know the format.', true);
    return;
  }
  playerWait('The channel stopped. Trying again…');
  clearTimeout(tv.again);
  tv.again = setTimeout(() => { if (P.id === id && isTuned() && (!video.paused || video.ended || video.error)) tuneIn(); }, Math.min(15000, 1000 * 2 ** tv.tries++));
}
setInterval(() => {
  if (!isTuned() || !P.plays || video.paused || document.hidden) return;
  const [at, since] = tv.still;
  if (video.currentTime !== at) {
    tv.still = [video.currentTime, seconds()];
    if (video.currentTime > 10) tv.tries = 0;
  } else if (seconds() - since > 25) { tv.still = [at, seconds()]; fellOff(); }
}, 2000);
video.addEventListener('playing', () => {
  if (!isTuned()) return;
  tv.ran = true;
  pSmall.hidden = $('p-small').hidden;
});

document.addEventListener('keydown', (e) => {
  if ($('player').hidden || !isTuned() || e.ctrlKey || e.metaKey || e.altKey || !pSide.hidden) return;
  const dir = { PageUp: 'prev', ArrowLeft: 'prev', PageDown: 'next', ArrowRight: 'next' }[e.key];
  if (dir && !inField(e.target)) { e.preventDefault(); stepChannel(dir); }
});
