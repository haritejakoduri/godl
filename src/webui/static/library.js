'use strict';

// What there is to watch and hear, and a search across everything. See
// src/daemon/library.rs and find.rs for what's behind it.

const L = { mark: null, items: [], loaded: false, kind: 'all', failed: new Set(), more: null, seq: 0 };
const LIB_KINDS = [['all', 'All'], ['film', 'Films'], ['series', 'Series'], ['music', 'Music'], ['channel', 'Channels']];
const itemOf = (id) => L.items.find((i) => i.id === id);
const libPage = () => here.view === 'watch' && ['', 'library', 'item'].includes(here.name);

async function loadLibrary() {
  const seq = ++L.seq;
  try {
    const { mark, items } = await api('GET', 'api/library');
    if (seq !== L.seq) return;
    Object.assign(L, { mark, items, loaded: true });
    // What there was no picture of may have one by now.
    L.failed.clear();
    renderLibrary();
    if (!$('player').hidden) showPlay();
  } catch { L.mark = null; /* with the next word from the feed */ }
}
onFeed.push((data) => {
  if (libPage() || !$('player').hidden) { if (data.library !== L.mark) { L.mark = data.library; loadLibrary(); } }
  if (here.view === 'watch' && !here.name) renderGoing();
});

// ---------- pictures ----------

const query2 = (o) => new URLSearchParams(o).toString();
const frameOf = (e) => 'api/library/picture?' + query2({ job: e.job, file: e.file });
function picturesOf(i) {
  const all = [];
  if (i.found && i.found.picture) all.push('api/library/picture?' + query2({ kind: i.kind, name: i.found.picture }));
  if (i.kind === 'channel') all.push('api/follows/' + encodeURIComponent(i.id.slice(8)) + '/picture');
  if (i.entries[0]) all.push(frameOf(i.entries[0]));
  return all;
}
// The first of these that there is, over one drawn from the name.
function poster(name, pictures, kind) {
  const letter = (/[\p{L}\p{N}]/u.exec(name) || [''])[0].toUpperCase();
  const box = el('span', { class: 'poster', 'data-c': [...name].reduce((n, c) => (n * 31 + c.codePointAt(0)) % 6, 0), 'aria-hidden': 'true' },
    letter ? el('i', { text: letter }) : null, icon({ music: 'note', channel: 'person' }[kind] || 'film'));
  const next = () => {
    const src = pictures.find((p) => !L.failed.has(p));
    if (!src) return;
    box.append(el('img', { src, alt: '', loading: 'lazy', onerror: (e) => { e.target.remove(); L.failed.add(src); next(); } }));
  };
  next();
  return box;
}
function doneBar(part) {
  const far = el('i');
  far.style.width = Math.round(part * 100) + '%';
  return el('i', { class: 'begun' }, far);
}

// ---------- the start of it ----------

function whatIs(i) {
  const n = i.entries.length;
  if (i.kind === 'film') return i.year ? String(i.year) : 'Film';
  if (i.kind === 'series') return count(n, 'episode');
  if (i.kind === 'music') return i.by || count(n, 'song');
  return count(n, 'video');
}
function posterCard(i) {
  const seen = i.kind !== 'music' && i.entries.every((e) => e.seen), one = i.entries.find((e) => e.at);
  const p = poster(i.title, picturesOf(i), i.kind);
  if (one && one.length && i.kind === 'film') p.append(doneBar(one.at / one.length));
  if (seen) p.append(el('span', { class: 'seen' }, icon('check')));
  return el('a', { class: 'lib-one', href: address('watch', 'item', i.id) }, p, el('b', { text: i.title }), el('small', { text: whatIs(i) + (seen ? ' · watched' : '') }));
}

function showPosters(box, most) {
  const some = LIB_KINDS.filter(([k]) => k === 'all' || L.items.some((i) => i.kind === k));
  if (!some.some(([k]) => k === L.kind)) L.kind = 'all';
  const chips = box.querySelector('.lib-kinds'), grid = box.querySelector('.posters');
  chips.hidden = some.length < 3;
  choices(chips, some, L.kind, (k) => { L.kind = k; for (const g of document.querySelectorAll('.posters')) g.key = ''; if (L.more) L.more.reset(); renderLibrary(); });
  const all = L.items.filter((i) => L.kind === 'all' || i.kind === L.kind), shown = all.slice(0, most);
  const key = JSON.stringify(shown.map((i) => [i.id, i.title, i.year, i.found, i.entries.length, i.entries.map((e) => [e.seen, e.at])]));
  if (grid.key === key) return all.length;
  grid.key = key;
  grid.replaceChildren(...shown.map(posterCard));
  return all.length;
}

function renderLibrary() {
  if (here.view !== 'watch') return;
  if (!here.name) {
    $('watch-lib').hidden = !L.items.length;
    const all = L.items.length && showPosters($('watch-lib'), window.innerWidth < 700 ? 6 : 12);
    const link = $('h-lib').querySelector('a');
    link.textContent = all > 6 ? 'All ' + all.toLocaleString() : 'All';
    link.setAttribute('aria-label', 'All of the library');
    const s = state.info.settings;
    $('lib-ask').hidden = s.look_up_names || prefs.noNames || !L.items.some((i) => i.kind === 'film' || i.kind === 'series');
    renderGoing();
  } else if (here.name === 'library') {
    if (!L.more) { L.more = growing('div', renderLibrary); $('watch-library').append(L.more.end); }
    L.more.of(showPosters($('watch-library'), L.more.n));
  } else if (here.name === 'item') renderItem();
}

$('lib-yes').addEventListener('click', () => { $('lib-ask').hidden = true; keep({ look_up_names: true }).then(loadLibrary); });
$('lib-no').addEventListener('click', () => { prefs.noNames = true; savePrefs(); $('lib-ask').hidden = true; });

// What was begun, the last of it first and large.
function whereIn(j) {
  for (const i of L.items) for (const e of i.entries) if (e.job === j.id && e.file === (j.watched.file || e.file)) return { i, e };
  return {};
}
const episodeIs = (e) => (e.season > 0 || e.episode > 0 ? joined([e.season > 0 && 'Season ' + e.season, e.episode > 0 && 'episode ' + e.episode]).replace(' · ', ', ') : '');
function renderGoing() {
  const all = [...state.jobs.values()].filter((j) => unseen(j) && playable(j)).sort((a, b) => (b.watched.when || b.ended || b.created) - (a.watched.when || a.ended || a.created));
  const key = JSON.stringify([L.items.length, all.map((j) => [j.id, unseen(j)])]);
  $('watch-going').hidden = !all.length;
  if ($('going').key === key) return;
  $('going').key = key;
  const goOn = (j) => {
    const { i, e } = whereIn(j);
    if (i) playEntry(i, e); else play(j);
  };
  const cards = all.slice(0, 12).map((j, n) => {
    const { i, e } = whereIn(j), name = i ? i.title : jobName(j), says = joined([i && episodeIs(e), unseenLine(j)]);
    const pictures = i ? (i.kind === 'channel' ? [frameOf(e)] : [...picturesOf(i), frameOf(e)]) : [];
    const p = poster(name, pictures, i ? i.kind : jobKind(j) === 'note' ? 'music' : 'film');
    const far = doneBar(1 - unseen(j) / j.watched.length), title = i && i.kind === 'channel' ? e.name : name;
    if (!n) return el('button', { type: 'button', class: 'gl hero', onclick: () => goOn(j) }, p, el('span', { class: 'x' }, el('b', { text: title }), el('span', { text: says }), far), el('span', { class: 'rb play-it' }, icon('play')));
    p.append(far, icon('play'));
    return el('button', { type: 'button', class: 'film', onclick: () => goOn(j) }, p, el('b', { text: title }), el('small', { text: says }));
  });
  $('going').replaceChildren(...[cards[0], cards.length > 1 ? el('div', { class: 'shelf' }, ...cards.slice(1)) : null].filter(Boolean));
}

// The first page of the section is tv.js's, too.
{
  const home = PAGES.watch[''], { open, tools } = home;
  home.open = () => { open(); L.mark = null; renderLibrary(); loadLibrary(); };
  home.tools = () => [round('Search everything', 'search', openFind, 'gl'), ...tools()];
}
addPage('watch', 'library', { title: 'Library', tools: () => [round('Search everything', 'search', openFind, 'gl')], open() { renderLibrary(); loadLibrary(); } });

// ---------- one of them ----------

let season = null;   // the one that's shown
addPage('watch', 'item', {
  up: '#watch/library', anywhere: true, bare: 'library',
  title: ([id]) => (itemOf(id) || { title: '' }).title || 'Library',
  tools([id]) {
    const b = round('More', 'more', () => { const i = itemOf(id); if (i) openMenu(b, wholeMenu(i)); }, 'gl');
    b.setAttribute('aria-haspopup', 'menu');
    return [b];
  },
  open() { season = null; $('watch-item').key = ''; renderItem(); loadLibrary(); },
});

const files = (some) => some.map((e) => [e.job, e.file]);
async function libraryDo(what, said) {
  try {
    await api('POST', 'api/library/do', what);
    if (said) toast(said);
  } catch (err) { sorry(err); }
  await loadLibrary();
}
function wholeMenu(i) {
  const all = files(i.entries), seen = i.entries.every((e) => e.seen), kept = i.entries.every((e) => e.keep);
  return [
    i.kind !== 'music' && { text: seen ? 'Not watched yet' : 'Mark as watched', icon: 'check', do: () => libraryDo({ do: 'seen', files: all, on: !seen }) },
    i.kind !== 'music' && { text: kept ? 'May be deleted again' : 'Keep', note: kept ? '' : 'Never deleted by itself', icon: 'star', do: () => libraryDo({ do: 'keep', files: all, on: !kept }) },
    (i.kind === 'film' || i.kind === 'series') && { text: 'Correct the name', icon: 'doc', do: () => correct(i, i.entries) },
    i.kind === 'channel' && { text: 'What it’s followed with', icon: 'follow', do: () => go(address('watch', 'follow', i.id.slice(8))) },
  ].filter(Boolean);
}
function entryMenu(i, e) {
  return [
    i.kind !== 'music' && { text: e.seen ? 'Not watched yet' : 'Mark as watched', icon: 'check', do: () => libraryDo({ do: 'seen', files: files([e]), on: !e.seen }) },
    i.kind !== 'music' && { text: e.keep ? 'May be deleted again' : 'Keep', note: e.keep ? '' : 'Never deleted by itself', icon: 'star', do: () => libraryDo({ do: 'keep', files: files([e]), on: !e.keep }) },
    i.kind !== 'music' && { text: 'Correct the name', icon: 'doc', do: () => correct(i, [e]) },
    { text: 'Show the download', icon: 'folder', do: () => go(address('downloads', e.job)) },
  ].filter(Boolean);
}

const minutes = (s) => (s < 90 ? Math.max(1, Math.round(s)) + ' s' : s < 6000 ? Math.round(s / 60) + ' min' : Math.floor(s / 3600) + ' h ' + Math.round((s % 3600) / 60) + ' min');
const entrySays = (e, i) => (e.at && e.length ? left(e.length - e.at) : joined([e.seen && 'Watched', e.length ? minutes(e.length) : bytes(e.size), e.keep && i.kind !== 'music' && 'kept']));

function renderItem() {
  const box = $('watch-item'), i = itemOf(here.at[1]);
  if (!i) {
    if (L.loaded) box.replaceChildren(el('div', { class: 'gl card none' }, el('p', { text: 'That isn’t there any more, or it’s called something else now.' }), button('The library', '', () => go('#watch/library', true))));
    box.key = '';
    return;
  }
  const seasons = i.kind === 'series' ? [...new Set(i.entries.map((e) => e.season || 0))] : [];
  if (season === null || (seasons.length && !seasons.includes(season))) {
    // Where one is with it.
    const at = i.entries.find((e) => e.at) || i.entries[i.entries.map((e) => e.seen).lastIndexOf(true) + 1] || i.entries[0];
    season = at.season || 0;
  }
  const key = JSON.stringify([i, season]);
  if (box.key === key) return;
  if (box.key === '') renderHead();
  box.key = key;
  const was = box.contains(document.activeElement) && document.activeElement.dataset.e;
  const next = i.entries.find((e) => e.at) || (i.kind === 'series' && i.entries.find((e) => !e.seen)) || i.entries[0];
  const says = joined([i.kind === 'film' ? 'Film' : { series: 'Series', music: 'Music', channel: 'Channel you follow' }[i.kind], i.by, i.year > 0 && String(i.year), i.kind === 'film' ? entrySays(next, i) : count(i.entries.length, { series: 'episode', music: 'song' }[i.kind] || 'video')]);
  const does = next.at ? 'Go on' : i.kind === 'film' && next.seen ? 'Watch again' : i.kind === 'music' ? 'Play' : 'Watch';
  const top = el('div', { class: 'lib-top' }, poster(i.title, picturesOf(i), i.kind), el('div', {}, el('p', { text: says }),
    i.kind === 'series' && episodeIs(next) ? el('p', { text: joined([episodeIs(next), next.name]) }) : null, button(does, 'play', () => playEntry(i, next), 'cta')));
  const rows = [];
  if (i.kind !== 'film' || i.entries.length > 1) {
    const some = i.entries.filter((e) => !seasons.length || (e.season || 0) === season);
    if (seasons.length > 1) {
      const chips = el('div', { class: 'chips lib-kinds' });
      choices(chips, seasons.map((n) => [n, n ? 'Season ' + n : 'Others']), season, (n) => { season = n; renderItem(); });
      rows.push(chips);
    }
    rows.push(el('ul', { class: 'gl card rows' }, ...some.map((e, n) => {
      const name = e.name || base(e.file), number = i.kind === 'series' ? e.episode : i.kind === 'music' ? n + 1 : 0;
      const more = round('More about ' + name, 'more', () => openMenu(more, entryMenu(i, e)));
      more.setAttribute('aria-haspopup', 'menu');
      return el('li', { class: 'row' + (e.seen ? ' is-seen' : '') }, el('span', { class: 'num n', 'aria-hidden': 'true' }, e.seen ? icon('check') : number > 0 ? String(number) : icon('play')),
        el('button', { type: 'button', class: 'x', 'data-e': e.job + '/' + e.file, onclick: () => playEntry(i, e) }, el('b', { text: number > 0 && i.kind === 'series' ? number + '. ' + (e.name || 'Episode ' + number) : name }), el('span', { text: entrySays(e, i) }), e.at && e.length ? doneBar(e.at / e.length) : null), more);
    })));
  }
  const notes = [];
  if (i.kind === 'film' || i.kind === 'series') notes.push(el('p', { class: 'foot-note' }, 'Named by the file. ', button('Correct the name', '', () => correct(i, i.entries), 'quiet')));
  if (i.found && /^https:/.test(i.found.link)) {
    notes.push(el('p', { class: 'foot-note' }, i.kind === 'series' ? 'Picture and names from ' : 'Picture from ', el('a', { href: i.found.link, target: '_blank', rel: 'noopener', text: i.kind === 'series' ? 'TVmaze' : 'TMDB' }),
      i.kind === 'series' ? ', CC BY-SA.' : '. This product uses the TMDB API but is not endorsed or certified by TMDB.'));
  }
  box.replaceChildren(top, ...rows, ...notes);
  if (was) { const b = [...box.querySelectorAll('[data-e]')].find((n) => n.dataset.e === was); if (b) b.focus({ preventScroll: true }); }
}

// What it's called is only how its file is named. The user may know better.
async function correct(i, some) {
  const one = some.length === 1 ? some[0] : null;
  let kind = i.kind === 'series' ? 'series' : i.kind === 'film' ? 'film' : 'series';
  const put = (label, value, number) => {
    const input = el('input', number ? { type: 'number', min: 0, max: 9999, inputmode: 'numeric', value: value || '' } : { type: 'text', maxlength: 200, value, spellcheck: 'false' });
    return Object.assign(el('label', { class: 'well field' }, el('span', { class: 'lab', text: label }), input), { input });
  };
  const name = put('Name', i.title), year = put('Year', i.year > 0 && i.year, true), se = put('Season', one && one.season > 0 && one.season, true), ep = put('Episode', one && one.episode, true);
  const which = el('div', { class: 'chips' }), numbers = el('div', { class: 'two-up' }, se, ep);
  const pick = (k) => { kind = k; numbers.hidden = !one || k !== 'series'; choices(which, [['film', 'Film'], ['series', 'Series']], k, pick); };
  pick(kind);
  const does = await ask(one ? 'What is it?' : 'What are they?', one ? base(one.file) : count(some.length, 'file'), [['Save', 'save', 'cta'], ['Go by the file’s name', 'file']], [which, name, year, numbers]);
  if (!does) return;
  const what = { do: 'name', files: files(some), kind: '', title: '', year: 0, season: 0, episode: 0 };
  if (does === 'save') {
    if (!name.input.value.trim()) { toast('It needs a name.', true); return; }
    Object.assign(what, { kind, title: name.input.value.trim(), year: +year.input.value || 0 });
    if (one && kind === 'series') Object.assign(what, { season: +se.input.value || 0, episode: +ep.input.value || 0 });
  }
  const gone = here.at[1];
  await libraryDo(what, 'Saved');
  // It may be another one's now.
  const now = L.items.find((n) => n.entries.some((e) => e.job === some[0].job && e.file === some[0].file));
  if (now && now.id !== gone && here.at[1] === gone && !itemOf(gone)) go(address('watch', 'item', now.id), true);
}

// ---------- playing, and what comes after ----------

const titleIn = (i, e) => (i.kind === 'film' ? i.title : i.kind === 'series' ? joined([i.title, episodeIs(e)]) : e.name || i.title);
function playEntry(i, e) {
  const j = state.jobs.get(e.job), req = { kind: 'job', job: e.job, file: e.file }, title = titleIn(i, e);
  if (j) seen(j);
  $('p-next').hidden = true;
  order.item = i.id;
  if ($('player').hidden) { openPlayer(req, title, e.job); return; }
  keepPlace();
  P.req = req;
  P.files = [];
  $('p-title').textContent = title;
  showFiles();
  loadFiles(e.job);
  startSession();
}
// What follows on what's playing now.
function comesNext() {
  if (!P.req || P.req.kind !== 'job') return null;
  const f = P.req.file || (P.info && P.info.file);
  for (const i of L.items) {
    const at = i.entries.findIndex((e) => e.job === P.req.job && (e.file === f || (!f && i.entries.length === 1)));
    if (at < 0) continue;
    const e = i.kind === 'series' || i.kind === 'music' ? i.entries[at + 1] : null;
    return e ? { i, e } : null;
  }
  return null;
}
function offerNext() {
  const next = comesNext();
  $('p-next').hidden = !next;
  if (next) $('p-next').replaceChildren(icon('next'), el('span', { text: 'Next: ' + (joined([next.e.episode > 0 && 'episode ' + next.e.episode, next.e.name]) || base(next.e.file)) }));
}
$('p-next').addEventListener('click', () => { const next = comesNext(); if (next) playEntry(next.i, next.e); });
onEnded.push(() => {
  if (!P.info) return;
  const next = comesNext();
  if (next && !P.info.video) playEntry(next.i, next.e); else offerNext();
});
video.addEventListener('timeupdate', () => {
  const d = duration();
  if (!P.info || !P.info.video || P.info.live || !(d > 300)) return;
  const ends = d - now() < 25;
  if (ends && $('p-next').hidden) offerNext(); else if (!ends) $('p-next').hidden = true;
});
video.addEventListener('emptied', () => { $('p-next').hidden = true; });

// ---------- searching ----------

const FOUND = {
  going: ['On the way', 'download'], film: ['Films', 'film'], series: ['Series', 'film'], music: ['Music', 'note'], channel: ['Channels you follow', 'person'],
  video: ['Videos', 'film'], file: ['Files', 'file'], history: ['Downloaded before', 'clock'], tv: ['TV channels', 'tv'],
};
let findSeq = 0, findTimer = 0;
function openFind(q) { go(typeof q === 'string' && q ? address('watch', 'find', q) : '#watch/find'); }
addPage('watch', 'find', {
  title: 'Search', anywhere: true,
  open([q]) {
    if (q !== undefined) $('find-q').value = q;
    setTimeout(() => $('find-q').focus({ preventScroll: true }), 60);
    find();
  },
});

async function find() {
  const q = $('find-q').value.trim(), seq = ++findSeq;
  if (!q) { $('find-out').replaceChildren(); say($('find-says'), 'Films, songs, files, channels and what’s still downloading, in one list.'); return; }
  let r;
  try { r = await api('GET', 'api/search?' + query2({ q })); } catch (err) { if (seq === findSeq) say($('find-says'), err.message); return; }
  if (seq !== findSeq) return;
  say($('find-says'), r.groups.length ? '' : 'Nothing here is called “' + q + '”.');
  $('find-out').replaceChildren(...r.groups.map((g) => el('section', { class: 'gl card' }, el('h2', { text: FOUND[g.kind][0] + (g.total > g.hits.length ? ' · ' + g.hits.length + ' of ' + g.total : '') }),
    el('ul', { class: 'rows' }, ...g.hits.map((h) => foundRow(g.kind, h))))));
}
function foundRow(kind, h) {
  const many = h.count > 0 && { series: count(h.count, 'episode'), music: count(h.count, 'song'), channel: count(h.count, 'video') }[kind];
  const what = { going: 'Downloading', film: 'Film', music: 'Music', file: KIND_WORD[h.of] || 'File', history: 'Not here any more, or part of a download' }[kind];
  const of = kind === 'file' ? '' : h.of;
  const does = kind === 'tv' ? () => openChannel({ id: h.channel, name: h.name, group: h.of, shows: [] }, {})
    : kind === 'channel' ? () => go(address('watch', 'follow', h.follow))
      : h.item && !h.file ? () => go(address('watch', 'item', h.item))
        : h.item && kind === 'film' ? () => go(address('watch', 'item', 'film:' + h.job + '/' + h.file))
          : h.item ? () => playFound(h)
            : h.job ? () => go(address('downloads', h.job)) : () => go(address('watch', 'follow', h.follow));
  return el('li', { class: 'row' }, kind === 'file' ? tile(KIND_WORD[h.of] ? h.of : 'file') : el('span', { class: 't', 'data-k': { film: 'film', series: 'film', video: 'film', music: 'note', tv: 'doc', channel: 'folder' }[kind] || 'file', 'aria-hidden': 'true' }, icon(FOUND[kind][1])),
    el('button', { type: 'button', class: 'x', onclick: does }, el('b', { text: h.name || h.of }), el('span', { text: joined([of, many || what]) })), el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next')));
}
async function playFound(h) {
  if (!itemOf(h.item)) await loadLibrary();
  const i = itemOf(h.item), e = i && i.entries.find((n) => n.job === h.job && n.file === h.file);
  if (e) playEntry(i, e); else go(address('downloads', h.job));
}
$('find-q').addEventListener('input', () => { clearTimeout(findTimer); findTimer = setTimeout(find, 120); });
// Back to it later, it's still there.
$('find-out').addEventListener('click', () => { const q = $('find-q').value.trim(); if (here.name === 'find') history.replaceState(history.state, '', q ? address('watch', 'find', q) : '#watch/find'); }, true);
$('watch-find').addEventListener('keydown', (e) => {
  const all = [$('find-q'), ...$('find-out').querySelectorAll('.x')], at = all.indexOf(document.activeElement);
  if (e.key === 'Enter' && at === 0 && all[1]) { e.preventDefault(); all[1].click(); return; }
  const to = { ArrowDown: at + 1, ArrowUp: at - 1 }[e.key];
  if (to === undefined || at < 0 || !all[to]) return;
  e.preventDefault();
  all[to].focus();
});

// The search in Downloads only looks at those. From there it's one tap to all.
$('job-filter').addEventListener('input', () => {
  const q = $('job-filter').value.trim();
  $('find-all').hidden = !q;
  $('find-all').replaceChildren(icon('search'), el('span', { text: 'Search everything for “' + q + '”' }));
});
$('find-all').addEventListener('click', () => openFind($('job-filter').value.trim()));

// ---------- its settings ----------

onSettings.push((s) => {
  $('s-names').checked = s.look_up_names;
  $('names').hidden = !s.look_up_names;
  $('s-film-says').textContent = s.film_key_set ? 'There’s one. Type another to replace it, or a dash to forget it.' : 'Free, from your account at themoviedb.org.';
  $('s-film-key').value = '';
  $('s-film-key').placeholder = s.film_key_set ? '••••••' : 'None';
});
$('s-names').addEventListener('change', (e) => keep({ look_up_names: e.target.checked }));
$('s-film-key').addEventListener('change', () => { const key = field('s-film-key'); if (key) keep({ film_key: /^[-–—]$/.test(key) ? '' : key }, 'Saved'); });
