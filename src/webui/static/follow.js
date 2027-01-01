'use strict';

// Channels and playlists whose new videos come by themselves: a button in
// the form for a new download, a line in Watch, and pages of their own
// below that. See src/daemon/follow.rs for what's behind it.

// `looking` is which of how many it's at, while it looks at them. `feed` is
// what sources.js found at the link in the form for a new download.
const F = { all: [], mark: null, shown: '', looking: null, feed: null };
const followOf = (id) => F.all.find((f) => f.id === id);
const news = (n) => el('span', { class: 'news-n n', text: n + ' new' });

function face(f) {
  const box = el('span', { class: 'face', 'aria-hidden': 'true' }, icon(f && f.playlist ? 'list' : 'person'));
  if (f && f.picture) box.append(el('img', { src: 'api/follows/' + encodeURIComponent(f.id) + '/picture', alt: '', onerror: (e) => e.target.remove() }));
  return box;
}

const qualityOf = (f) => (f.quality ? QUALITY[f.quality] || f.quality : 'its own');
// Which of a feed's are wanted.
const words = (f) => joined([f.with && 'with “' + f.with + '”', f.without && 'not “' + f.without + '”']) || 'everything new';
const pausedSince = (f) => {
  const s = ago(f.paused);
  return 'Paused ' + (/now$|ago$/.test(s) ? s : 'since ' + s);
};
const going = () => F.all.filter((f) => !f.paused);
const keepIs = (n) => (n ? 'Last ' + n : 'All');

// ---------- what's known of them ----------

async function loadFollows() {
  try {
    F.all = await api('GET', 'api/follows');
    renderFollows();
  } catch { F.mark = null; /* with the next word from the feed */ }
}

// Asks for something, and shows how it is then.
async function followDo(what) {
  try {
    const some = await api('POST', 'api/follows/do', what);
    if (what.do === 'remove') F.all = F.all.filter((f) => f.id !== what.id);
    else F.all = F.all.map((f) => some.find((s) => s.id === f.id) || f);
    renderFollows();
    return some;
  } catch (e) {
    toast(e.message, true);
    // A switch goes back to how it is.
    renderFollows();
    return null;
  }
}

onFeed.push((data) => {
  if (data.follow !== F.mark) {
    F.mark = data.follow;
    loadFollows();
  } else renderFollows();
});

// ---------- the pages ----------

// Video sites take yt-dlp, which can't be on an iPhone. Feeds don't.
onStart.push(() => {
  if (onIphone()) $('follow-none').querySelector('p').textContent = 'Follow a podcast or another feed, and what’s new comes by itself while godl is open.';
});

function renderFollows() {
  if (here.view === 'new') renderFollowNew();
  if (here.view === 'watch' && here.name === 'follow') renderFollowPage();

  const n = F.all.reduce((sum, f) => sum + f.new, 0), latest = F.all.find((f) => f.new) || F.all[0];
  const key = JSON.stringify([n, latest && [latest.id, latest.picture]]);
  if ($('watch-following').key !== key) {
    $('watch-following').key = key;
    const text = latest ? el('b', { text: 'Following' }) : el('b', { text: onIphone() ? 'Follow a podcast' : 'Follow a channel or podcast' }, el('small', { text: 'What’s new comes by itself' }));
    $('watch-following').replaceChildren(el('a', { class: 'gl line follows', href: '#watch/follow' }, face(latest), text, n ? news(n) : null, icon('next')));
  }
  const some = [];
  for (const f of F.all) for (const v of f.videos) if (v.new) some.push([f, v]);
  some.sort((a, b) => b[1].found - a[1].found);
  $('watch-new').hidden = !some.length;
  const now = JSON.stringify(some.slice(0, 12).map(([f, v]) => [f.id, v.id, ago(v.found)]));
  if ($('follow-new').key === now) return;
  $('follow-new').key = now;
  $('follow-new').replaceChildren(...some.slice(0, 12).map(([f, v]) => el('button', { type: 'button', class: 'film', onclick: () => openVideo(f, v) },
    el('span', { class: 'pic', 'data-k': 'film' }, f.picture ? el('img', { src: 'api/follows/' + encodeURIComponent(f.id) + '/picture', alt: '' }) : null, icon('play')),
    el('b', { text: v.title || v.link }), el('small', { text: joined([f.name, ago(v.found)]) }))));
}

// Plays it if it's here, or else goes to where it is or can be had.
function openVideo(f, v) {
  const j = state.jobs.get(v.job);
  if (j && playable(j)) play(j);
  else go(j ? address('downloads', j.id) : address('watch', 'follow', f.id));
}

function renderFollowPage() {
  const f = followOf(here.at[1]), one = !!here.at[1];
  const again = document.querySelector('.follow-again');
  if (again) { again.disabled = !going().length; again.setAttribute('aria-busy', String(!!F.looking)); }
  const pauses = document.querySelector('.follow-pause');
  if (pauses) showPause(pauses, here.at[1]);
  if (one && !f) {
    if (F.mark !== null && F.shown) { go('#watch/follow', true); }
    return;
  }
  for (const [id, on] of [['follow-paused', one && f.paused], ['follow-videos', one && f.videos.length], ['follow-set', one], ['follow-all', !one && F.all.length], ['follow-none', !one && !F.all.length], ['follow-import', !one]]) $(id).hidden = !on;
  if (one) return renderFollowed(f);
  $('follow-get').hidden = true;
  $('follow-note').textContent = !F.all.length ? '' : F.looking ? 'Looking for new videos' + (F.looking.of > 1 ? ', ' + F.looking.at + ' of ' + F.looking.of : '') + '…'
    : !going().length ? 'While they’re paused, godl doesn’t look for new videos.'
    : 'godl looks for new videos ' + everyHours(state.info.settings.follow_hours) + (onIphone() ? ', while it’s open' : '') + '. What was there before you followed is left alone.';
  const list = $('follow-all').firstElementChild, key = JSON.stringify(F.all.map((g) => [g.id, g.name, g.picture, g.new, g.auto, g.quality, g.error, g.paused && pausedSince(g)]));
  if (list.key === key) return;
  list.key = key;
  list.replaceChildren(...F.all.map((g) => {
    const says = g.paused ? pausedSince(g) : g.error ? 'Couldn’t look: ' + g.error : joined([g.rss ? 'A feed' : g.playlist ? 'A playlist' : 'New videos', !g.auto ? 'only listed' : g.rss ? words(g) : qualityOf(g).replace('Sound', 'sound')]);
    return el('li', { class: 'row' }, face(g), el('a', { class: 'x', href: address('watch', 'follow', g.id) }, el('b', { text: g.name }), el('span', { text: says })),
      g.new ? news(g.new) : null, el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next')));
  }));
}

function renderFollowed(f) {
  if (F.shown !== f.id) { F.shown = f.id; renderHead(); }
  if (f.paused) {
    $('follow-paused').querySelector('span').textContent = pausedSince(f);
    $('follow-paused').querySelector('small').textContent = f.rss ? 'godl doesn’t look for what’s new.' : 'godl doesn’t look for new videos.';
  }
  // Those that wait for the user's word.
  const wait = unchosen(f);
  $('follow-get').hidden = !wait;
  $('follow-get').textContent = wait === 1 ? 'Download the new one' : 'Download all ' + wait + ' new';
  $('follow-auto').checked = f.auto;
  $('follow-auto').parentNode.querySelector('b').firstChild.data = f.rss ? 'Download what’s new' : 'Download new videos';
  $('follow-auto').parentNode.querySelector('small').textContent = f.auto ? '' : 'They’re only listed here.';
  $('follow-tell').checked = f.tell;
  $('follow-telegram').checked = f.telegram;
  $('follow-telegram').parentNode.querySelector('small').textContent = state.info.settings.telegram_send === 'none' ? 'The settings say that nothing is sent by itself.' : '';
  $('follow-quality').hidden = f.rss;
  $('follow-quality').querySelector('em').textContent = qualityOf(f);
  for (const [id, is] of [['follow-with', f.with], ['follow-without', f.without]]) { $(id).hidden = !f.rss; $(id).querySelector('em').textContent = is || (id === 'follow-with' ? 'Any' : 'None'); }
  $('follow-dir').hidden = f.output === undefined;
  $('follow-dir').querySelector('em').textContent = f.output || !state.info.settings.sort ? folderName(f.output) : folderName(kindFolder('film'));
  $('follow-keep').querySelector('small').textContent = f.keep ? 'Older ones are deleted by themselves' : '';
  $('follow-keep').querySelector('em').textContent = keepIs(f.keep);
  $('follow-note').hidden = !!f.paused;
  $('follow-note').textContent = F.looking ? 'Having a look…' : joined([f.error ? 'Couldn’t look ' + ago(f.checked) + ': ' + f.error : f.checked ? 'Looked ' + ago(f.checked) : 'It’ll have its first look soon',
    !f.videos.length && 'What was there before you followed is left alone']) + (f.error ? '' : '.');

  const list = $('follow-videos').firstElementChild;
  const rows = f.videos.map((v) => [v, state.jobs.get(v.job)]);
  const line = ([v, j]) => joined([v.new && 'New', v.duration > 0 && lengthIs(v.duration), j && !ready(j) ? jobLine(j) : j && unseen(j) ? unseenLine(j) : ago(v.found)]);
  const key = JSON.stringify([f.id, f.keep > 0, rows.map((r) => [r[0].id, r[0].kept, r[1] && r[1].status, line(r)])]);
  // Not under the finger that is on it.
  if (list.key === key) return;
  list.key = key;
  const had = [...list.children].findIndex((li) => li.contains(document.activeElement));
  list.replaceChildren(...rows.map((r) => {
    const [v, j] = r, name = v.title || v.link, own = el('b', { text: name }), about = el('span', { text: line(r) });
    const get = () => followDo({ do: 'download', id: f.id, video: v.id });
    const x = j ? el('button', { type: 'button', class: 'x', onclick: () => openVideo(f, v) }, own, about) : el('a', { class: 'x', href: v.link, target: '_blank', rel: 'noopener noreferrer' }, own, about);
    const keeps = j && f.keep ? round(v.kept ? 'Don’t keep “' + name + '” for good' : 'Keep “' + name + '” for good', v.kept ? 'starred' : 'star',
      () => followDo({ do: 'keep', id: f.id, video: v.id, on: !v.kept }), v.kept ? 'kept' : '') : null;
    const does = !j ? round('Download “' + name + '”', 'download', get) : playable(j) ? round('Watch “' + name + '”', 'play', () => openVideo(f, v)) : null;
    return el('li', { class: 'row' }, tile(j && ready(j) ? jobKind(j) : !f.rss ? 'film' : isTorrent(v.link) ? 'torrent' : 'note'), x, keeps, does);
  }));
  if (had >= 0 && list.children[had]) (list.children[had].querySelector('.rb') || list.children[had].querySelector('.x')).focus({ preventScroll: true });
}

// How many are only listed, and new.
const unchosen = (f) => (f.auto ? 0 : f.videos.filter((v) => v.new && !state.jobs.has(v.job)).length);

// Those seen once on its page aren't new the next time, unless they wait to be
// chosen.
function leaveFollowed() {
  const f = followOf(F.shown);
  F.shown = '';
  if (f && f.new && !unchosen(f)) followDo({ do: 'seen', id: f.id });
}

addPage('watch', 'follow', {
  anywhere: true,
  title: ([id]) => (id ? (followOf(id) || { name: 'Following' }).name : 'Following'),
  tools: ([id]) => (id ? [showPause(round('Pause', 'pause', () => pauseOrResume(), 'gl follow-pause'), id), round('More', 'more', (e) => followMenu(e.currentTarget, id), 'gl')]
    : [round('Refresh', 'retry', () => lookNow(going()), 'gl follow-again'), showPause(round('Pause all', 'pause', (e) => pauseOrResume(e.currentTarget), 'gl follow-pause')), round('Follow another', 'plus', followAnother, 'gl')]),
  open: ([id]) => {
    if (F.shown && F.shown !== id) leaveFollowed();
    renderFollowPage();
  },
  close: leaveFollowed,
});

function followMenu(by, id) {
  const f = followOf(id);
  if (!f) return;
  openMenu(by, [
    f.paused ? { text: 'Resume', icon: 'play', do: () => resumeFollow([f]) } : { text: 'Look for new videos now', icon: 'retry', do: () => lookNow([f]) },
    !f.paused && { text: 'Pause', icon: 'pause', do: () => pauseFollow(f) },
    unchosen(f) > 0 && { text: 'None of the new ones', icon: 'check', do: () => followDo({ do: 'seen', id }) },
    { text: 'Open its page', icon: 'open', now: true, do: () => window.open(f.link, '_blank', 'noopener') },
    null,
    { text: 'Stop following', icon: 'close', bad: true, do: () => unfollow(f) },
  ].filter((it) => it !== false));
}

// ---------- pausing ----------

// To pause the one that's open or all of them, or go on once that's done.
function showPause(b, id) {
  const some = id ? F.all.filter((g) => g.id === id) : F.all, off = some.length > 0 && some.every((g) => g.paused);
  b.disabled = !some.length;
  b.title = (off ? 'Resume' : 'Pause') + (id ? '' : ' all');
  b.setAttribute('aria-label', b.title);
  setIcon(b.firstChild, off ? 'play' : 'pause');
  return b;
}

// Of the one that's open, or else of all of them. If only some are paused
// either may be meant.
function pauseOrResume(by) {
  const f = followOf(here.at[1]), off = F.all.filter((g) => g.paused);
  if (f) return f.paused ? resumeFollow([f]) : pauseFollow(f);
  if (!off.length) return pauseFollow(null);
  if (off.length === F.all.length) return resumeFollow(F.all);
  openMenu(by, [{ text: 'Pause all', icon: 'pause', do: () => pauseFollow(null) }, { text: 'Resume all', icon: 'play', note: off.length + ' paused', do: () => resumeFollow(off) }]);
}

async function pauseFollow(f) {
  if (await followDo({ do: 'pause', id: f ? f.id : '' })) toast(f ? f.name + ' is paused' : 'All are paused, and so are their downloads');
}

async function resumeFollow(some) {
  const one = some.length === 1 ? some[0] : null, listed = some.every((f) => !f.auto);
  const how = await ask('Resume ' + (one ? one.name : 'all ' + some.length) + '?',
    (listed ? 'From where you paused, godl tells you of what came out meanwhile, too.' : 'From where you paused, what came out meanwhile is downloaded, too. From now, it’s only listed here.')
    + ' Half-finished downloads go on either way.',
    [['Continue from where I paused', 'then', 'cta'], ['Continue from now', 'now', 'chip']]);
  if (!how) return;
  const from_now = how === 'now';
  // All of them are more than those that are paused, which is the same here.
  if (await followDo({ do: 'resume', id: one ? one.id : '', from_now })) toast(one ? one.name + ' goes on' : 'All of them go on');
}
$('follow-paused').querySelector('button').addEventListener('click', () => pauseOrResume());

// One after another, as godl does it too: all in one go could take longer
// than a browser waits for an answer.
async function lookNow(some) {
  if (F.looking || !some.length) return;
  const known = (f) => new Set(f.videos.map((v) => v.id));
  let fresh = 0, wrong = [];
  for (const [i, was] of some.entries()) {
    F.looking = { at: i + 1, of: some.length };
    // Given up meanwhile.
    const f = followOf(was.id);
    if (!f) continue;
    renderFollows();
    const had = known(f);
    try {
      const [now] = await api('POST', 'api/follows/do', { do: 'check', id: f.id });
      fresh += now.videos.filter((v) => v.new && !had.has(v.id)).length;
      F.all = F.all.map((g) => (g.id === now.id ? now : g));
    } catch (e) { wrong.push([f.name, e.message]); }
  }
  F.looking = null;
  await loadFollows();
  renderFollows();
  const news = fresh ? count(fresh, 'new video') : 'Nothing new';
  if (!wrong.length) toast(news);
  else if (some.length === 1) toast(wrong[0][1], true);
  else toast(news + '. Couldn’t look at ' + (wrong.length === 1 ? wrong[0][0] + ': ' + wrong[0][1] : wrong.length + ' of ' + some.length), true);
}

async function unfollow(f) {
  if (!await ask('Stop following ' + f.name + '?', 'New videos don’t come any more. Those you have stay.', [['Stop following', true, 'chip bad']])) return;
  F.shown = '';
  if (await followDo({ do: 'remove', id: f.id })) {
    toast('You don’t follow ' + f.name + ' any more');
    if (here.at[1] === f.id) goUp('#watch/follow');
  }
}

const setFollow = (to) => followDo(Object.assign({ do: 'change', id: F.shown }, to));
$('follow-get').addEventListener('click', () => followDo({ do: 'download', id: F.shown }));
$('follow-auto').addEventListener('change', (e) => setFollow({ auto: e.target.checked }));
$('follow-tell').addEventListener('change', (e) => setFollow({ tell: e.target.checked }));
$('follow-telegram').addEventListener('change', (e) => setFollow({ telegram: e.target.checked }));
$('follow-quality').addEventListener('click', (e) => {
  const f = followOf(F.shown);
  openMenu(e.currentTarget, state.info.presets.map((p) => ({ text: QUALITY[p.name] || p.name, on: p.name === f.quality, do: () => setFollow({ format: p.format }) })));
});
$('follow-dir').addEventListener('click', async () => {
  const f = followOf(F.shown), dir = await pickFolder('Save to', f.output, state.info.downloads, { note: 'New videos go here. Those you have stay where they are.' });
  if (dir !== undefined && dir !== f.output) followDo({ do: 'change', id: f.id, output: dir });
});
$('follow-keep').addEventListener('click', (e) => {
  const f = followOf(F.shown);
  openMenu(e.currentTarget, [...new Set([0, 3, 5, 10, 20, 50, f.keep])].sort((a, b) => a - b).map((n) => ({ text: n ? 'The last ' + n : 'All of them', on: n === f.keep, do: () => keepLast(f, n) })));
});
for (const [id, key, title, text] of [['follow-with', 'with', 'Only names with', 'Only what has one of these words in its name is downloaded. Put a comma between them.'],
  ['follow-without', 'without', 'No names with', 'What has one of these words in its name is left out. Put a comma between them.']]) {
  $(id).addEventListener('click', async () => {
    const f = followOf(F.shown), input = el('input', { type: 'text', placeholder: key === 'with' ? 'Such as desktop' : 'Such as beta', spellcheck: 'false', autocapitalize: 'off', 'aria-label': title });
    input.value = f[key];
    input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); ask.close(true); } });
    setTimeout(() => input.focus());
    if (await ask(title, text, [['Save', true, 'chip']], [el('div', { class: 'well field' }, input)])) followDo({ do: 'change', id: f.id, [key]: input.value.trim() });
  });
}
async function keepLast(f, n) {
  const over = f.videos.filter((v) => !v.kept && state.jobs.has(v.job) && ready(state.jobs.get(v.job))).length - n;
  if (n && over > 0 && !await ask('Keep only the last ' + n + '?', (over === 1 ? 'The oldest one' : 'The oldest ' + over) + ' that godl downloaded from ' + f.name + ' will be deleted. One you’re half-way through stays.', [['Delete the older ones', true, 'chip bad']])) return;
  setFollow({ keep: n });
}

// ---------- following another ----------

async function follow(body, what) {
  toast('Having a look at ' + what + '…');
  const [f] = await api('POST', 'api/follows', body);
  F.all = [...F.all.filter((g) => g.id !== f.id), f];
  toast('You follow ' + f.name + ' now');
  return f;
}

async function followAnother() {
  const link = el('input', { type: 'url', placeholder: 'https://…', spellcheck: 'false', autocapitalize: 'off', 'aria-label': 'Its link' });
  link.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); ask.close(true); } });
  setTimeout(() => link.focus());
  const yes = await ask('Follow', onIphone() ? 'Paste the link of a podcast or another RSS feed, or of a page that has one.' : 'Paste the link of a channel or a playlist, of any video of the channel’s, or of a podcast or another RSS feed.', [['Follow', true, 'chip']], [el('div', { class: 'well field' }, link)]);
  const url = link.value.trim();
  if (!yes || !url) return;
  try {
    const f = await follow({ links: [url] }, hostOf(url) || url);
    if (here.view === 'watch' && here.name === 'follow') go(address('watch', 'follow', f.id));
  } catch (e) { toast(e.message, true); }
}
$('follow-none').querySelector('button').addEventListener('click', followAnother);

// In the form for a new download: whose video it is, or the list itself.
const whoseNew = () => (newLinks().length !== 1 ? null : kind === 'social' ? look.of && look.of.follow : F.feed && F.feed.link && F.feed.at === newLinks()[0] ? F.feed : null) || null;
const isFollowed = (w) => F.all.find((f) => (w.link && f.link.indexOf(w.link) === 0) || (f.name === w.name && hostOf(f.link) === hostOf(w.link || newLinks()[0])));
let followBusy = false;
function renderFollowNew() {
  const w = whoseNew(), b = $('new-follow'), f = w && isFollowed(w);
  b.hidden = !w;
  b.disabled = followBusy;
  if (w) b.replaceChildren(icon(f ? 'check' : 'follow'), el('span', { text: (f ? 'You follow ' : 'Follow ') + (w.name || 'this list') }));
}
onNew.push(renderFollowNew);
$('new-follow').addEventListener('click', async () => {
  const w = whoseNew(), old = w && isFollowed(w);
  if (!w) return;
  if (old) { go(address('watch', 'follow', old.id)); return; }
  followBusy = true;
  renderFollowNew();
  try {
    const feed = w === F.feed;
    const f = await follow(Object.assign(newJobs(feed ? 'url' : 'social', [w.link || newLinks()[0]]), { single: false }), w.name || 'it');
    // One who gave a video's link may want that too.
    if ((feed || !w.link) && here.view === 'new') go(address('watch', 'follow', f.id), true);
  } catch (e) { say($('new-msg'), e.message, 'err'); }
  followBusy = false;
  renderFollowNew();
});
