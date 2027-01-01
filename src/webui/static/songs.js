'use strict';

// Albums and playlists as songs: what couldn't be had of them, and the
// lyrics in the player.

// ---------- what's missing ----------

const missingOf = el('div', { class: 'gl d-missing', hidden: true });
$('d-files').before(missingOf);

onDetail.push((j) => {
  const n = j.missing || 0, what = j.sound ? 'song' : 'video';
  set(D, 'missing', n ? [j.id, n, j.status].join() : '', async (v) => {
    if (!v) { missingOf.hidden = true; return; }
    let all;
    try { all = await api('GET', 'api/jobs/' + encodeURIComponent(j.id) + '/missing'); } catch { return; }
    if (D.id !== j.id || D.last.missing !== v) return;
    const rows = all.map((m) => el('li', { class: 'file' }, el('div', {}, el('div', {}, el('b', { text: m.title || m.link || m.id || 'One of them' }), el('small', { text: m.why })))));
    const few = rows.length > 8 ? rows.splice(8) : [], ul = el('ul', { class: 'files' }, ...rows);
    const rest = few.length ? button('Show all ' + all.length, '', () => { ul.append(...few); rest.remove(); }, 'quiet') : null;
    missingOf.replaceChildren(...[
      el('div', { class: 'f-head' }, el('strong', { text: count(n, what) + (n === 1 ? ' isn’t here' : ' aren’t here') }), rest),
      ul,
      j.status === 'completed' ? el('div', { class: 'm-again' }, button(n === 1 ? 'Try it again' : 'Try these again', '', () => jobAction([j.id], 'retry-missing'), 'cta')) : null,
    ].filter(Boolean));
    missingOf.hidden = false;
  });
});

// ---------- the setting ----------

onSettings.push(() => { $('s-lyrics').checked = state.info.settings.save_lyrics; });
$('s-lyrics').addEventListener('change', (e) => keep({ save_lyrics: e.target.checked }));

// ---------- lyrics in the player ----------

const lyricsBox = el('div', { class: 'p-words', tabindex: '0', 'aria-label': 'Lyrics', hidden: true });
$('p-stage').after(lyricsBox);
const SUNG = { times: [], at: -1, touched: 0 };

// Each line with when it's sung, or with null if it isn't said.
function readLyrics(text) {
  const all = [], stamp = /^\s*\[(\d+):(\d+(?:\.\d+)?)\]/;
  let off = 0;
  for (let line of text.split(/\r?\n/)) {
    const at = [], o = /^\[offset:\s*([+-]?\d+)\]/i.exec(line);
    if (o) { off = +o[1] / 1000; continue; }
    for (let m; (m = stamp.exec(line)); line = line.slice(m[0].length)) at.push(+m[1] * 60 + +m[2]);
    for (const t of at) all.push({ t, text: line.trim() });
    if (!at.length) all.push({ t: null, text: line.trim() });
  }
  const timed = all.filter((l) => l.t !== null);
  return timed.length ? timed.map((l) => ({ t: Math.max(0, l.t - off), text: l.text })).sort((a, b) => a.t - b.t) : all;
}

onPlay.push(async (info) => {
  lyricsBox.hidden = true;
  $('player').classList.remove('sung');
  Object.assign(SUNG, { times: [], at: -1, touched: 0 });
  const { id, req } = P, file = req && (req.file || (info && info.file));
  if (!info || info.video || req.kind !== 'job' || !file) return;
  let text;
  try { ({ text } = await api('GET', 'api/jobs/' + encodeURIComponent(req.job) + '/lyrics?file=' + encodeURIComponent(file))); } catch { return; }
  if (P.id !== id || !text.trim()) return;
  const lines = readLyrics(text);
  SUNG.times = lines[0].t === null ? [] : lines.map((l) => l.t);
  lyricsBox.replaceChildren(...lines.map((l) => (l.t === null ? el('p', { text: l.text }) : el('button', { type: 'button', text: l.text || '♪', onclick: () => seekTo(l.t) }))));
  lyricsBox.classList.toggle('timed', SUNG.times.length > 0);
  lyricsBox.hidden = false;
  lyricsBox.scrollTop = 0;
  $('player').classList.add('sung');
  singAlong();
});

function singAlong() {
  if (!SUNG.times.length || lyricsBox.hidden) return;
  const t = now() + 0.2;
  let at = -1;
  while (at + 1 < SUNG.times.length && SUNG.times[at + 1] <= t) at++;
  if (at === SUNG.at) return;
  const was = lyricsBox.children[SUNG.at], is = lyricsBox.children[at];
  SUNG.at = at;
  if (was) was.classList.remove('on');
  if (is) is.classList.add('on');
  // Not away from where someone is reading.
  if (Date.now() - SUNG.touched < 4000) return;
  lyricsBox.scrollTo({ top: is ? is.offsetTop - lyricsBox.clientHeight / 2 + is.offsetHeight / 2 : 0, behavior: lessMotion.matches ? 'auto' : 'smooth' });
}
video.addEventListener('timeupdate', singAlong);
for (const e of ['wheel', 'touchmove']) lyricsBox.addEventListener(e, () => { SUNG.touched = Date.now(); }, { passive: true });
