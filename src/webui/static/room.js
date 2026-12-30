'use strict';

// Room on the disk: warnings, cleaning up and how much was downloaded. And
// the settings for when to download, for the proxy and for archives.

const space = { data: null, at: 0, asking: false, ticked: new Map() };
const TODAY_AT = (t) => {
  const d = new Date(t * 1000), days = Math.round((new Date(d).setHours(0, 0, 0, 0) - new Date().setHours(0, 0, 0, 0)) / 864e5);
  const day = days <= 0 ? 'Today' : days === 1 ? 'Tomorrow' : d.toLocaleDateString([], { weekday: 'long', day: 'numeric', month: 'long' });
  return day + ' at ' + d.toLocaleTimeString([], { hour: 'numeric' });
};
const waitsForRoom = () => [...state.jobs.values()].some((j) => j.due === -3);

// ---------- the card in Downloads ----------

async function loadRoom(all) {
  if (space.asking) return;
  space.asking = true;
  try {
    const r = await api('GET', all ? 'api/room' : 'api/room/disks');
    space.data = Object.assign({}, space.data, r);
    space.at = Date.now();
  } catch { /* asked again soon */ }
  space.asking = false;
  renderRoomCard();
}
onFeed.push(() => {
  if (here.view !== 'downloads') return;
  const waits = waitsForRoom(), old = Date.now() - space.at;
  if (waits !== space.waited || old > (waits ? 10000 : 60000)) { space.waited = waits; loadRoom(waits && !(space.data && space.data.most && old < 60000)); }
});

const GROUPS = { watched: 'Videos you’ve watched', unpacked: 'Archives already unpacked', large: 'Everything else, the largest first' };
const groupName = (g) => GROUPS[g.what] || g.name || 'A channel';
const groupIcon = { watched: ['film', 'film'], unpacked: ['zip', 'zip'], channel: ['folder', 'person'], large: ['file', 'file'] };
const groupTile = (g) => el('span', { class: 't', 'data-k': groupIcon[g.what][0], 'aria-hidden': 'true' }, icon(groupIcon[g.what][1]));
const groupSays = (g) => joined([count(g.items.length, { watched: 'video', channel: 'video', unpacked: 'archive' }[g.what] || 'download'), bytes(g.size)]);

function renderRoomCard() {
  const box = $('room-card'), { data } = space;
  const d = data && data.disks.find((n) => n.waits || (data.min && n.free < data.min));
  box.hidden = !d;
  if (!d) return;
  const few = (data.most || []).filter((g) => g.what !== 'large').slice(0, 3);
  if (few.length < 3) for (const g of (data.most || []).filter((n) => n.what === 'large')) few.push(...g.items.slice(0, 3 - few.length).map((p) => ({ what: 'large', name: p.name, items: [p], size: p.size, one: true })));
  const key = JSON.stringify([d.waits, bytes(d.free), bytes(d.needs), data.min, few.map((g) => [g.name, g.size])]);
  if (box.key === key) return;
  box.key = key;
  const where = data.disks.length > 1 ? ' where “' + folderName(d.folder) + '” is' : '';
  const says = joined([d.waits && d.needs > 0 && (d.waits === 1 ? 'It needs ' : 'They need ') + bytes(d.needs) + ' more.']) + (data.min ? ' godl always leaves ' + bytes(data.min) + ' free.' : '');
  box.replaceChildren(
    el('div', { class: 'room-top' }, icon('alert'), el('div', {}, el('h2', { id: 'h-room', text: 'Only ' + bytes(d.free) + ' free' + where }),
      d.waits ? el('p', { text: (d.waits === 1 ? '1 download waits' : d.waits + ' downloads wait') + ' until there’s room' }) : null, el('p', { class: 'hint', text: says.trim() }))),
    ...(few.length ? [el('p', { class: 'lab room-most', text: 'What takes the most' }), el('ul', { class: 'rows' }, ...few.map((g) => el('li', { class: 'row' }, groupTile(g),
      el('div', { class: 'x' }, el('b', { text: g.one ? g.name : groupName(g) }), el('span', { text: g.one ? bytes(g.size) : groupSays(g) })))))] : []),
    el('div', { class: 'room-do' }, button('Make room', '', () => go('#settings/room'), 'cta')));
}

// ---------- making room ----------

const pieceKey = (p) => p.job + (p.files ? '/' + p.files.join('/') : '');
addPage('settings', 'room', {
  title: 'Make room',
  open() { space.ticked.clear(); $('settings-room').replaceChildren(el('p', { class: 'foot-note', text: 'Looking…' })); loadMost(); },
});
async function loadMost() {
  try { space.data = await api('GET', 'api/room'); space.at = Date.now(); } catch (err) { sorry(err); return; }
  const there = new Set([].concat(...space.data.most.map((g) => g.items.map(pieceKey))));
  for (const k of [...space.ticked.keys()]) if (!there.has(k)) space.ticked.delete(k);
  renderMost();
  renderRoomCard();
}
function renderMost() {
  const box = $('settings-room'), { disks, most } = space.data;
  const tickBox = (label, on, some, change) => {
    const input = el('input', { type: 'checkbox', 'aria-label': label });
    input.checked = on;
    input.indeterminate = !on && some;
    input.addEventListener('change', () => change(input.checked));
    return input;
  };
  const total = () => [...space.ticked.values()].reduce((n, p) => n + p.size, 0);
  const cta = button('', 'trash', async () => {
    const all = [...space.ticked.values()], size = bytes(total());
    if (!(await ask('Delete ' + size + '?', count(all.length, 'thing') + ' that godl downloaded. That’s for good: it only makes room once it’s gone.', [['Delete ' + size, true, 'cta']]))) return;
    cta.disabled = true;
    try { await api('POST', 'api/room', { items: all.map((p) => ({ job: p.job, files: p.files || [] })) }); toast(size + ' deleted'); } catch (err) { sorry(err); }
    loadMost();
  }, 'cta');
  const foot = () => {
    const n = total();
    cta.disabled = !n;
    cta.replaceChildren(icon('trash'), n ? 'Delete ' + bytes(n) : 'Tick what can go');
  };
  const drawn = most.map((g) => {
    const head = tickBox(groupName(g), false, false, (on) => { for (const p of g.items) if (on) space.ticked.set(pieceKey(p), p); else space.ticked.delete(pieceKey(p)); sync(); });
    const rows = g.items.map((p) => {
      const input = tickBox(p.name, false, false, (on) => { if (on) space.ticked.set(pieceKey(p), p); else space.ticked.delete(pieceKey(p)); sync(); });
      return { p, input, li: el('li', {}, el('label', { class: 'row' }, input, tick(), el('span', { class: 'x' }, el('b', { text: p.name }), el('span', { text: bytes(p.size) })))) };
    });
    const sync = () => {
      const n = g.items.filter((p) => space.ticked.has(pieceKey(p))).length;
      head.checked = n === g.items.length;
      head.indeterminate = n > 0 && !head.checked;
      for (const r of rows) r.input.checked = space.ticked.has(pieceKey(r.p));
      foot();
    };
    sync();
    const list = el('ul', { class: 'rows' }, ...rows.map((r) => r.li));
    return el('section', { class: 'gl card set room-group' }, el('label', { class: 'row room-head' }, head, tick(), el('span', { class: 'x' }, el('b', { text: groupName(g) }), el('span', { text: groupSays(g) })), groupTile(g)),
      g.items.length > 5 ? el('details', { open: g.what === 'large' }, el('summary', { class: 'line' }, el('b', { text: 'One by one' }), icon('next')), list) : list);
  });
  foot();
  box.replaceChildren(el('section', { class: 'gl card set room-disks' }, ...disks.map((d) => el('div', { class: 'line' }, el('b', {}, bytes(d.free) + ' free', el('small', { text: 'Where “' + folderName(d.folder) + '” is' + (d.waits ? '. ' + (d.short > 0 ? bytes(d.short) + ' has to go for ' : 'There’s room for ') + (d.waits === 1 ? 'the download that waits' : 'the ' + d.waits + ' that wait') : '') }))))),
    ...(drawn.length ? drawn.concat(el('div', { class: 'set room-foot' }, cta)) : [el('p', { class: 'foot-note', text: 'godl has downloaded nothing that could go.' })]));
}

// ---------- what goes by itself ----------

const DAYS_AFTER = [1, 3, 7, 14, 30];
addPage('settings', 'clean', { title: 'Watched videos', open: loadClean });
async function loadClean() {
  let r;
  try { r = await api('GET', 'api/clean'); } catch (err) { sorry(err); return; }
  if (here.name !== 'clean') return;
  $('s-clean-on').checked = r.on;
  $('clean-days').hidden = !r.on;
  const days = DAYS_AFTER.includes(r.days) ? DAYS_AFTER : [...DAYS_AFTER, r.days].sort((a, b) => a - b);
  choices($('clean-days').querySelector('.chips'), days.map((n) => [n, count(n, 'day')]), r.days, (n) => keep({ clean_days: n }).then(loadClean));
  const all = r.on ? r.items : [], go_ = all.filter((g) => !g.keep), size = go_.reduce((n, g) => n + g.size, 0);
  $('clean-list').hidden = !all.length;
  $('h-clean').textContent = 'What goes, and when';
  $('clean-list').querySelector('ul').replaceChildren(...all.map((g) => el('li', { class: 'row' }, tile('film'),
    el('div', { class: 'x' }, el('b', { text: g.name }), el('span', { text: joined([g.keep ? 'Stays' : TODAY_AT(g.at), bytes(g.size)]) })),
    button(g.keep ? 'Don’t keep' : 'Keep', '', async () => {
      try { await api('POST', 'api/library/do', { do: 'keep', files: [[g.job, '']], on: !g.keep }); } catch (err) { sorry(err); }
      loadClean();
    }))));
  $('clean-note').textContent = !r.on ? 'Nothing is deleted by itself, except what you set for a channel you follow.'
    : (go_.length ? bytes(size) + (r.bin ? ' goes to the ' + r.bin + ', and makes room once that’s emptied. ' : ' is deleted for good. ') : 'Nothing will be deleted. ') + 'You’re told the day before. ' + (r.bin ? 'What’s on a drive without a ' + r.bin + ' stays, too. ' : '') + 'What you only half watched, moved, share or marked as kept stays. Channels you follow have a setting of their own for how many to keep.';
}
$('s-clean-on').addEventListener('change', (e) => keep({ clean_on: e.target.checked }).then(loadClean));

// ---------- how much was downloaded ----------

const usage = { by: 'weeks', at: 0, data: null };
addPage('settings', 'usage', {
  title: 'Downloaded',
  async open() {
    usage.at = 0;
    try { usage.data = await api('GET', 'api/usage'); } catch (err) { sorry(err); return; }
    renderUsage();
  },
});
function renderUsage() {
  const all = usage.data[usage.by], one = all[usage.at], [y, m, d] = one.from.split('-').map(Number), from = new Date(y, m - 1, d);
  const name = usage.by === 'weeks' ? ['This week', 'Last week'][usage.at] || 'Week of ' + from.toLocaleDateString([], { day: 'numeric', month: 'long' })
    : usage.at ? from.toLocaleDateString([], { month: 'long', year: 'numeric' }) : 'This month';
  const kinds = el('div', { class: 'chips' });
  choices(kinds, [['weeks', 'By week'], ['months', 'By month']], usage.by, (by) => { Object.assign(usage, { by, at: 0 }); renderUsage(); $('settings-usage').querySelector('[aria-checked=true]').focus(); });
  const [n, unit] = sized(one.total), most = Math.max(...one.parts.map(([, b]) => b), 1);
  const turn = (label, to, by) => { const b = round(label, to, () => { usage.at += by; renderUsage(); const same = $('settings-usage').querySelector('[aria-label="' + label + '"]'); if (!same.disabled) same.focus(); }); b.disabled = !all[usage.at + by]; return b; };
  $('settings-usage').replaceChildren(kinds, el('section', { class: 'gl card set usage' },
    el('div', { class: 'usage-top' }, turn('Earlier', 'back', 1), el('h2', { text: name, 'aria-live': 'polite' }), turn('Later', 'next', -1)),
    el('p', { class: 'big n' }, el('strong', { text: n }), el('small', { text: unit })),
    el('ul', {}, ...one.parts.map(([part, b]) => {
      const fill = el('i');
      fill.style.width = b ? Math.max(3, (b / most) * 100) + '%' : '0';
      return el('li', {}, el('span', { class: 'usage-of', text: part }), el('span', { class: 'usage-bar', 'aria-hidden': 'true' }, fill), el('span', { class: 'n', text: b ? bytes(b) : '–' }));
    }))),
  el('p', { class: 'foot-note', text: 'Counted on this ' + thisThing() + ' and sent to nobody. Links, videos, torrents and servers together, for a year.' }));
}

// ---------- when to download ----------

const WEEK = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
const EVERY = 127;
function dayPicks(box, key, now) {
  box.replaceChildren(...WEEK.map((name, n) => el('button', { type: 'button', class: 'chip', 'aria-pressed': String(!!(now & (1 << n))), 'aria-label': name, title: name, text: name[0], onclick: () => {
    const next = state.info.settings[key] ^ (1 << n);
    if (!next) { toast('Choose one day at least, or turn it off.', true); return; }
    keep({ [key]: next }).then(() => box.children[n].focus({ preventScroll: true }));
  } })));
}
function daysAre(bits) {
  if (bits === EVERY) return '';
  if (bits === 31) return 'on weekdays';
  if (bits === 96) return 'at weekends';
  return 'on ' + WEEK.filter((_, n) => bits & (1 << n)).map((d) => d.slice(0, 3)).join(', ');
}
const atTime = (m) => clockTime(new Date(2000, 0, 1, Math.floor(m / 60), m % 60));

onSettings.push((s) => {
  dayPicks($('hours-days'), 'hours_days', s.hours_days);
  dayPicks($('slow-days'), 'slow_days', s.slow_days);
  $('s-slow').checked = s.slow_on;
  $('slow').hidden = !s.slow_on;
  $('s-slow-from').value = clockValue(s.slow_from);
  $('s-slow-to').value = clockValue(s.slow_to);
  $('s-slow-rate').value = s.slow_rate;
  $('s-slow-says').textContent = s.slow_on ? [rate(perSecond(s.slow_rate)) + ' from', atTime(s.slow_from), 'to', atTime(s.slow_to), daysAre(s.slow_days)].join(' ').trim() : 'So that others can use the internet, too.';
  $('s-min-free').value = s.min_free;
  $('s-clean-says').textContent = s.clean_on ? 'After ' + count(s.clean_days, 'day') : 'Off';
  const n = s.archive_passwords_count || 0;
  $('s-passwords-says').textContent = n ? n + ' saved' : 'None';
  $('pw-says').textContent = n ? count(n, 'password') + ' saved.' : 'There are none yet.';
  $('pw-clear').hidden = !n;
  $('s-proxy-says').textContent = !s.proxy_set ? 'None' : s.proxy_sites ? 'For some sites' : 'For everything';
  $('px-at').value = '';
  $('px-at').placeholder = s.proxy_shown || 'socks5://name:password@host:1080';
  $('px-sites').value = s.proxy_sites;
  $('px-off').hidden = !s.proxy_set;
});
$('s-slow').addEventListener('change', (e) => keep({ slow_on: e.target.checked }));
for (const [id, key] of [['s-slow-from', 'slow_from'], ['s-slow-to', 'slow_to']]) {
  $(id).addEventListener('change', (e) => {
    const [h, m] = e.target.value.split(':').map(Number);
    if (e.target.value) keep({ [key]: h * 60 + m }); else fillSettings();
  });
}
$('s-slow-rate').addEventListener('change', () => keep({ slow_rate: field('s-slow-rate') }, 'Saved'));
$('s-min-free').addEventListener('change', () => keep({ min_free: Math.max(0, Math.floor(+$('s-min-free').value || 0)) }, 'Saved').then(() => { space.at = 0; }));

// ---------- the proxy ----------

addPage('settings', 'proxy', { title: 'Proxy', open() { say($('px-msg'), ''); fillSettings(); } });
$('px-form').addEventListener('input', () => say($('px-msg'), ''));
$('px-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const at = field('px-at'), change = { proxy_sites: field('px-sites') };
  if (!at && !state.info.settings.proxy_set) { say($('px-msg'), 'Type where the proxy is first.', 'err'); $('px-at').focus(); return; }
  // Without another one, it's the one there is.
  if (at) change.proxy = at;
  try { await save(change); say($('px-msg'), 'godl uses it now, for new connections.', 'ok'); } catch (err) { say($('px-msg'), sentence(err), 'err'); }
});
$('px-try').addEventListener('click', async () => {
  const b = $('px-try');
  if (!field('px-at') && !state.info.settings.proxy_set) { say($('px-msg'), 'Type where the proxy is first.', 'err'); $('px-at').focus(); return; }
  b.disabled = true;
  say($('px-msg'), 'Trying it…');
  try { await api('POST', 'api/proxy/try', { proxy: field('px-at'), sites: field('px-sites') }); say($('px-msg'), 'It works.', 'ok'); } catch (err) { say($('px-msg'), sentence(err), 'err'); }
  b.disabled = false;
});
$('px-off').addEventListener('click', () => keep({ proxy: '' }, 'No proxy any more').then(() => $('px-at').focus()));

// ---------- passwords of archives ----------

addPage('settings', 'passwords', { title: 'Archive passwords', open() { say($('pw-msg'), ''); $('pw-new').value = ''; } });
$('pw-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  if (!$('pw-new').value.trim()) { say($('pw-msg'), 'Type a password first.', 'err'); $('pw-new').focus(); return; }
  try {
    state.info.settings = await api('POST', 'api/passwords', { add: $('pw-new').value });
    $('pw-new').value = '';
    fillSettings();
    say($('pw-msg'), 'Saved. What waits for a password is tried again.', 'ok');
  } catch (err) { say($('pw-msg'), sentence(err), 'err'); }
});
$('pw-clear').addEventListener('click', async () => {
  if (await ask('Forget all of them?', 'What’s unpacked already stays as it is.', [['Forget them', true, 'cta']])) keep({ archive_passwords: '' }, 'Forgotten');
});

// An archive that nobody could open yet: it's asked for where it's shown.
const NEEDS = 'it needs a password to be unpacked';   // as src/daemon/arrive.rs has it
const unlockForm = el('form', { class: 'gl card unlock', autocomplete: 'off', hidden: true });
$('d-acts').before(unlockForm);
onDetail.push((j) => {
  const on = j.status === 'completed' && j.note === NEEDS;
  unlockForm.hidden = !on;
  if (!on || unlockForm.key === j.id) return;
  unlockForm.key = j.id;
  const input = el('input', { type: 'text', autocomplete: 'off', autocapitalize: 'off', spellcheck: 'false' }), remember = el('input', { type: 'checkbox' });
  const msg = el('p', { class: 'msg', role: 'status' }), does = el('button', { type: 'submit', class: 'cta', text: 'Unpack it' });
  unlockForm.replaceChildren(el('h2', { text: 'This archive has a password' }), el('div', { class: 'fields' }, el('label', { class: 'well field' }, el('span', { class: 'lab', text: 'Password' }), input), msg),
    el('label', { class: 'line' }, el('b', {}, 'Remember it', el('small', { text: 'godl tries it on others, too.' })), remember, el('i', { class: 'sw' })), el('div', { class: 'room-do' }, does));
  unlockForm.onsubmit = async (e) => {
    e.preventDefault();
    if (!input.value) { say(msg, 'Type its password first.', 'err'); input.focus(); return; }
    does.disabled = true;
    say(msg, 'Unpacking…');
    try {
      await api('POST', 'api/jobs/' + encodeURIComponent(j.id) + '/unlock', { password: input.value, remember: remember.checked });
      toast('Unpacked');
      if (remember.checked) state.info.settings = (await api('GET', 'api/state')).settings;
    } catch (err) { say(msg, sentence(err), 'err'); input.focus(); }
    does.disabled = false;
  };
});
