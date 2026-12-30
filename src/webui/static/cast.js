// Playing on a TV. What's in app.js is known here.
//
// godl itself keeps the TV going, whether or not this page is open. The page
// only shows what the feed says is on there, and passes on what's pressed.
'use strict';

const air = {
  on: null,       // what's on the TV, as godl says it
  heard: 0,       // and when it did
  held: 0,        // what was just pressed counts until then, not what's heard
  dragging: '',   // the slider under the finger
  shows: false,   // whether the page with its buttons is open
  ended: false,   // whether it was stopped from here
};

const airAt = () => {
  const c = air.on, t = c.at + (c.phase === 'playing' ? (Date.now() - air.heard) / 1000 : 0);
  return c.length ? Math.min(t, c.length) : t;
};

// ---------- choosing one ----------

const thisDevice = () => 'Play on this ' + (window.matchMedia('(pointer: coarse)').matches ? (Math.min(screen.width, screen.height) < 600 ? 'phone' : 'tablet') : 'computer');

// Answers with the TV chosen, or with nothing.
async function pickTV(title, stay) {
  const list = el('ul', { class: 'well rows tvs' });
  const looking = el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'file' }, icon('wifi')), el('span', { class: 'x' }, el('b', { text: 'Looking for TVs…' }), el('span', { text: 'On your Wi-Fi' })));
  let open = true, timer = 0, was = '';
  const look = async () => {
    let r;
    try { r = await api('GET', 'api/cast/tvs'); } catch (err) { if (open) { was = ''; looking.querySelector('b').textContent = 'That didn’t work'; looking.querySelector('.x span').textContent = err.message; list.replaceChildren(looking); timer = setTimeout(look, 4000); } return; }
    if (!open) return;
    const now = JSON.stringify([r.tvs, r.searching]);
    if (now !== was) {
      was = now;
      const at = document.activeElement.dataset.tv;
      const on = air.on && air.on.phase !== 'failed' && air.on.tv.id;
      list.replaceChildren(...r.tvs.map((tv) => el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'doc', 'aria-hidden': 'true' }, icon(tv.sound_only ? 'sound' : 'tv')),
        el('button', { type: 'button', class: 'x', 'data-tv': tv.id, onclick: () => ask.close(tv) }, el('b', { text: tv.name }), el('span', { text: tv.id === on ? 'Playing now' : tv.sound_only ? 'Plays sound' : 'Ready' })), el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next')))));
      if (!r.tvs.length) {
        looking.querySelector('b').textContent = r.searching ? 'Looking for TVs…' : 'No TV found yet';
        looking.querySelector('.x span').textContent = r.searching ? 'On your Wi-Fi' : 'godl keeps looking';
        list.replaceChildren(looking);
      }
      const again = at && [...list.querySelectorAll('button')].find((b) => b.dataset.tv === at);
      if (again) again.focus();
    }
    timer = setTimeout(look, 1500);
  };
  list.append(looking);
  // The player keeps the rest of the page from being reached.
  $('ask').inert = false;
  const picked = ask('Play on', title, [], [list, el('p', { class: 'hint tvs-hint', text: 'Not here? Turn the TV on, and join both to the same Wi-Fi. It works with most smart TVs and streaming sticks.' })]);
  const back = $('ask-acts').lastChild;
  back.className = 'chip';
  back.textContent = stay;
  look();
  const tv = await picked;
  open = false;
  clearTimeout(timer);
  // Let the step back in the history be taken first.
  if (leaving) await leaving.over;
  return tv;
}

$('p-cast').addEventListener('click', async () => {
  if (onIphone()) { video.webkitShowPlaybackTargetPicker(); return; }
  const id = P.id, req = P.req, job = req && req.job && state.jobs.get(req.job);
  if (!id) return;
  const goes = !video.paused;
  video.pause();
  const title = $('p-title').textContent;
  const tv = await pickTV(title, thisDevice());
  if (P.id !== id) return;
  if (!tv) { if (goes) video.play().catch(() => {}); return; }
  const at = P.plays ? now() : P.info.at || keptPlace();
  playerWait('Handing it to ' + tv.name + '…');
  try {
    const r = await api('POST', 'api/cast', { tv: tv.id, session: id, at, audio: P.audio, subs: P.subs >= 0 ? P.subs : null, title, play: { req, title, job: job ? job.id : '' } });
    airHeard(r.cast, true);
    if (P.id === id) await closeLayer();
    openAir();
  } catch (err) {
    if (P.id === id) playerWait('');
    sorry(err);
  }
});

// ---------- the page with its buttons ----------

function openAir() {
  if (air.shows || !air.on) return;
  air.shows = true;
  const by = document.activeElement;
  $('onair').append($('toasts'));
  for (const n of page.children) n.inert = n !== $('onair');
  $('onair').hidden = false;
  page.style.overflow = 'hidden';
  stillWater(true);
  showAir();
  $('onair').focus({ preventScroll: true });
  openLayer(() => {
    air.shows = false;
    $('onair').hidden = true;
    page.append($('toasts'));
    for (const n of page.children) n.inert = false;
    page.style.overflow = '';
    stillWater(false);
    if (by && by.isConnected) by.focus({ preventScroll: true });
  });
}

function slide(input, fill, part) {
  // The end of the fill lies under the middle of the knob.
  fill.style.width = 'calc(17px + (100% - 34px) * ' + part.toFixed(4) + ')';
  if (document.activeElement !== input || !air.dragging) input.value = String(part * input.max);
}

function showAir() {
  const c = air.on;
  airBar();
  if (!c || !air.shows) return;
  const failed = c.phase === 'failed', loading = c.phase === 'loading', live = !c.length, paused = c.phase === 'paused' || failed;
  $('oa-tv').textContent = 'On ' + c.tv.name;
  $('oa-title').textContent = c.title;
  $('onair').classList.toggle('song', !c.picture);
  $('onair').classList.toggle('dark', failed || loading);
  const t = air.dragging === 'oa-seek' ? ($('oa-seek').value / 1000) * c.length : airAt();
  const says = failed ? 'It didn’t play: ' + c.error : loading ? 'Getting it ready on the TV…' : live ? (paused ? 'Paused' : 'Playing') : left(c.length - t);
  if ($('oa-says').textContent !== says) $('oa-says').textContent = says;
  $('oa-says').classList.toggle('err', failed);
  $('oa-time').hidden = live || failed;
  $('oa-at').textContent = clock(t);
  $('oa-length').textContent = clock(c.length);
  $('oa-seek').setAttribute('aria-valuetext', clock(t) + ' of ' + clock(c.length));
  if (!live) slide($('oa-seek'), $('oa-done'), Math.min(1, t / c.length));
  $('oa-rew').hidden = $('oa-fwd').hidden = live || failed;
  $('oa-rew').disabled = $('oa-fwd').disabled = $('oa-seek').disabled = loading;
  $('oa-play').disabled = loading;
  const does = failed ? 'Try again' : paused ? 'Play' : 'Pause';
  if ($('oa-play').getAttribute('aria-label') !== does) {
    $('oa-play').setAttribute('aria-label', does);
    $('oa-play').title = does;
    setIcon($('oa-play').firstChild, paused ? 'play' : 'pause');
  }
  $('oa-vol').hidden = c.volume === null || c.volume === undefined || failed;
  if (!$('oa-vol').hidden) slide($('oa-volume'), $('oa-loud'), air.dragging === 'oa-volume' ? $('oa-volume').value / 100 : c.volume);
  const where = thisDevice().replace('Play on this ', '');
  $('oa-here').title = 'Play it on this ' + where + ', from where the TV is';
}

// ---------- what godl says of it ----------

function airHeard(c, sure) {
  if (!sure && Date.now() < air.held) return;
  const was = air.on;
  air.on = c || null;
  air.heard = Date.now();
  if (was && !c) {
    if (air.shows) {
      if (asking()) ask.close();
      closeLayer().then(() => air.shows && closeLayer());
      if (!air.ended) toast('It’s over on ' + was.tv.name);
    }
    air.ended = false;
  }
  showAir();
}
onFeed.push((data) => airHeard(data.cast));
setInterval(() => { if (air.on && air.on.phase === 'playing' && !document.hidden) showAir(); }, 500);

async function tellTV(order, meanwhile) {
  if (!air.on) return;
  // Shown at once. The feed may still say how it was for a moment.
  Object.assign(air.on, { at: airAt() }, meanwhile);
  air.heard = Date.now();
  air.held = Date.now() + 4000;
  showAir();
  try {
    const r = await api('POST', 'api/cast/do', order);
    air.held = 0;
    if (!air.dragging) airHeard(r.cast, true);
  } catch (err) {
    air.held = 0;
    sorry(err);
  }
}
const airSeek = (t) => tellTV({ do: 'seek', to: t }, { at: t });
const airSkip = (by) => { if (air.on && air.on.length && air.on.phase !== 'loading' && air.on.phase !== 'failed') airSeek(Math.max(0, Math.min(air.on.length, airAt() + by))); };
function airPlay() {
  const c = air.on;
  if (!c || c.phase === 'loading') return;
  if (c.phase === 'failed') playOn(c.tv);
  else if (c.phase === 'paused') tellTV({ do: 'play' }, { phase: 'playing' });
  else tellTV({ do: 'pause' }, { phase: 'paused' });
}
async function playOn(tv) {
  try { airHeard((await api('POST', 'api/cast', { tv: tv.id })).cast, true); } catch (err) { sorry(err); }
}

$('oa-back').addEventListener('click', () => closeLayer());
$('oa-play').addEventListener('click', airPlay);
$('oa-rew').addEventListener('click', () => airSkip(-10));
$('oa-fwd').addEventListener('click', () => airSkip(10));
for (const [id, done] of [
  ['oa-seek', (v) => airSeek((v / 1000) * air.on.length)],
  ['oa-volume', (v) => tellTV({ do: 'volume', to: v / 100 }, { volume: v / 100 })],
]) {
  $(id).addEventListener('input', () => { air.dragging = id; showAir(); });
  $(id).addEventListener('change', () => { air.dragging = ''; if (air.on) done(+$(id).value); });
}

$('oa-other').addEventListener('click', async () => {
  if (!air.on) return;
  const tv = await pickTV(air.on.title, 'Stay on ' + air.on.tv.name);
  if (tv && air.on && (tv.id !== air.on.tv.id || air.on.phase === 'failed')) playOn(tv);
});
$('oa-here').addEventListener('click', async () => {
  air.ended = true;
  let was;
  try { was = (await api('DELETE', 'api/cast')).was; } catch (err) { air.ended = false; sorry(err); return; }
  const c = was || air.on;
  air.on = null;
  air.ended = false;
  if (air.shows) await closeLayer();
  airBar();
  if (c && c.play && c.play.req) openPlayer(Object.assign({}, c.play.req, { from: c.at > 2 ? c.at : 0 }), c.play.title, c.play.job);
});

document.addEventListener('keydown', (e) => {
  if (!air.shows || asking() || e.ctrlKey || e.metaKey || e.altKey || inField(e.target)) return;
  const does = { k: airPlay, ArrowRight: () => airSkip(10), ArrowLeft: () => airSkip(-10) }[e.key] || (e.key === ' ' && e.target.tagName !== 'BUTTON' ? airPlay : null);
  if (does) { e.preventDefault(); does(); }
});

// ---------- the way back to it ----------

const bar = {
  says: el('span'), name: el('b'),
  play: round('Pause', 'pause', airPlay),
  stop: round('Stop playing on the TV', 'close', async () => {
    air.ended = true;
    try { await api('DELETE', 'api/cast'); airHeard(null, true); } catch (err) { sorry(err); }
    air.ended = false;
  }),
};
bar.all = el('section', { class: 'gl card onbar', 'aria-label': 'On the TV', hidden: true }, el('div', { class: 'row' },
  el('span', { class: 't', 'data-k': 'doc', 'aria-hidden': 'true' }, icon('cast')), el('button', { type: 'button', class: 'x', onclick: openAir }, bar.name, bar.says), bar.play, bar.stop));
document.querySelector('main').prepend(bar.all);

function airBar() {
  const c = air.on;
  bar.all.hidden = !c;
  if (!c) return;
  const failed = c.phase === 'failed', paused = c.phase === 'paused';
  bar.name.textContent = c.title;
  bar.says.textContent = failed ? 'Didn’t play on ' + c.tv.name : joined(['On ' + c.tv.name, c.phase === 'loading' ? 'getting ready' : paused ? 'paused' : c.length ? left(c.length - airAt()) : '']);
  bar.play.hidden = failed || c.phase === 'loading';
  const does = paused ? 'Play' : 'Pause';
  if (bar.play.title !== does) {
    bar.play.title = does;
    bar.play.setAttribute('aria-label', does);
    setIcon(bar.play.firstChild, paused ? 'play' : 'pause');
  }
}
