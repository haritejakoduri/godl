'use strict';

// Order, names, new links and what happens once all is done. And in the form
// for a new download, what's special about its link: a range of files, a
// server that wants a login, a folder on one.

// What app.js asks it is at the end.

(() => {

// Something to type in, asked for the way ask() asks.
function askFor(title, text, label, value, yes, props) {
  const input = el('input', Object.assign({ type: 'text', spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off' }, props));
  input.value = value;
  const answer = ask(title, text, [[yes, true, 'cta']], [el('label', { class: 'well field' }, el('span', { class: 'lab', text: label }), input)]);
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); ask.close(true); } });
  input.focus();
  // A name without its ending, which is the part that stays.
  const dot = value.lastIndexOf('.');
  input.setSelectionRange(0, props && props.name === 'file' && dot > 0 ? dot : value.length);
  return answer.then((yes) => (yes && input.value.trim()) || '');
}

// Does something to one download, and says so if it couldn't be done.
async function doTo(j, action, to, done) {
  try {
    const r = await api('POST', 'api/jobs/action', { ids: [j.id], action, to });
    if (r.failed.length) toast(sentence({ message: r.failed[0].error }), true); else if (done) toast(done);
    return !r.failed.length;
  } catch (err) { sorry(err); return false; }
}

// ---------- their order ----------

// In the order they'll start in, whatever the list is sorted by.
const waiting = () => sortJobs([...state.jobs.values()].filter((j) => j.status === 'queued'), byTurn, true);
const putFirst = (j) => doTo(j, 'move', 'first', '“' + jobName(j) + '” is next');

// By so many places up or down.
async function moveBy(j, by) {
  const all = waiting(), i = all.findIndex((x) => x.id === j.id), to = i + by;
  if (i < 0 || to < 0 || to >= all.length) return;
  const rest = all.filter((x) => x.id !== j.id);
  if (await doTo(j, 'move', to === 0 ? 'first' : (rest[to] || { id: '' }).id)) toast('Number ' + (to + 1) + ' of ' + all.length + ' waiting');
}

const usualOrder = () => !JOB_ORDER[prefs.jobs] && !prefs.jobsRev;
onRow.push((row, j) => {
  const all = j.status === 'queued', next = all && state.next !== j.id && !j.due;
  set(row, 'next', next, (v) => {
    if (row.up) row.up.remove();
    row.up = v ? round('Next', 'up', () => putFirst(state.jobs.get(j.id)), 'up') : null;
    if (v) row.act.before(row.up);
  });
  const drags = all && inLine(j) && usualOrder() && window.matchMedia('(hover: hover) and (pointer: fine)').matches;
  set(row, 'drags', drags, (v) => {
    row.li.draggable = v;
    row.link.draggable = false;
    if (v) row.link.setAttribute('aria-keyshortcuts', 'Alt+ArrowUp Alt+ArrowDown'); else row.link.removeAttribute('aria-keyshortcuts');
  });
});

const list = $('rows-now');
const rowOf = (node) => { const li = node.closest && node.closest('li'); return [...state.rows].find(([, row]) => row.li === li) || []; };
list.addEventListener('keydown', (e) => {
  const by = { ArrowUp: -1, ArrowDown: 1 }[e.key], j = by && e.altKey && state.jobs.get(rowOf(e.target)[0]);
  if (!j || j.status !== 'queued') return;
  e.preventDefault();
  moveBy(j, by);
});

let drag = null;   // {id, over, after}
function markDrop(over, after) {
  for (const li of list.children) li.classList.remove('drop-before', 'drop-after');
  const row = over && state.rows.get(over);
  if (row) row.li.classList.add(after ? 'drop-after' : 'drop-before');
}
list.addEventListener('dragstart', (e) => {
  const [id, row] = rowOf(e.target);
  if (!row || !row.li.draggable || state.selecting) return;
  drag = { id };
  e.dataTransfer.effectAllowed = 'move';
  // Not as a link, or the page would take it for one to download.
  e.dataTransfer.setData('application/x-godl', id);
  row.li.classList.add('dragged');
});
list.addEventListener('dragover', (e) => {
  if (!drag) return;
  const [id, row] = rowOf(e.target), j = state.jobs.get(id);
  if (!row || !j || !inLine(j)) { drag.over = ''; markDrop(); return; }
  e.preventDefault();
  const box = row.li.getBoundingClientRect(), after = e.clientY > box.top + box.height / 2;
  Object.assign(drag, { over: id, after });
  markDrop(id, after);
});
list.addEventListener('drop', (e) => {
  if (!drag) return;
  e.preventDefault();
  e.stopPropagation();
  const { id, over, after } = drag, all = waiting().filter((j) => j.id !== id), i = all.findIndex((j) => j.id === over);
  const j = state.jobs.get(id);
  if (!j || i < 0) return;
  const at = i + (after ? 1 : 0);
  doTo(j, 'move', at === 0 ? 'first' : (all[at] || { id: '' }).id);
});
list.addEventListener('dragend', () => {
  const row = drag && state.rows.get(drag.id);
  if (row) row.li.classList.remove('dragged');
  drag = null;
  markDrop();
});

// ---------- one download ----------

async function rename(j) {
  const was = jobName(j), name = await askFor('Rename', j.status === 'completed' || j.type === 'url' && !isRunning(j) ? 'The file gets the new name too.' : 'It gets the new name once it’s here.', 'Name', was, 'Rename', { name: 'file' });
  if (name && name !== was) doTo(j, 'rename', name, 'Renamed');
}
const isRunning = (j) => j.status === 'active' || j.status === 'seeding';

async function newLink(j) {
  const link = await askFor('Paste a fresh link', 'To the same file. godl goes on from ' + (j.total > 0 ? percent(j.done, j.total) : bytes(j.done)) + ' if the server allows it.', 'Link', '', 'Go on', { inputmode: 'url', placeholder: 'https://…' });
  if (link) giveLink(j, linksIn(link)[0] || link);
}
async function giveLink(j, to) {
  try {
    const r = await askedFor([j.id], { action: 'new-link', to }, 'Start over?', 'Start over');
    if (r && r.failed.length) toast(sentence({ message: r.failed[0].error }), true);
    else if (r) toast('It goes on from the new link');
  } catch (err) { sorry(err); }
}

async function showInFolder(j) {
  try { await api('POST', 'api/jobs/' + encodeURIComponent(j.id) + '/show'); } catch (err) { sorry(err); }
}

// Everything that's asked again of a server that wouldn't have it.
const wantsLogin = (j) => j.status === 'failed' && /a username and a password$|that username and password$/.test(j.error || '');
const showsNewKey = (j) => j.status === 'failed' && /shows another key than before/.test(j.error || '');

onDetail.push((j) => {
  const { info } = state, next = j.status === 'queued' && state.next !== j.id;
  const stopped = j.type === 'url' && (j.status === 'failed' || j.status === 'paused') && !(j.total > 0 && j.done >= j.total);
  const facts = [next, stopped, wantsLogin(j), showsNewKey(j), j.rename || '', j.status === 'seeding', info.shows, j.torbox_only].join('|');
  set(D, 'does', facts, () => {
    const now = () => state.jobs.get(j.id);
    const line = (text, small, icon_, does) => el('button', { type: 'button', class: 'line', onclick: () => does(now()) }, el('b', { text }, small ? el('small', { text: small }) : null), icon(icon_));
    $('d-does').replaceChildren(...[
      showsNewKey(j) && line('Trust the server’s new key', 'Only if whoever runs it says that it was changed.', 'check', (x) => doTo(x, 'trust-server', '', 'It goes on')),
      wantsLogin(j) && line('Sign in to the server', '', 'person', async (x) => { const link = await askLogin(x.source); if (link) giveLink(x, link); }),
      next && line('Download it next', '', 'up', putFirst),
      stopped && !wantsLogin(j) && line('New link', j.status === 'failed' ? 'If this one has expired, paste a fresh one and go on.' : 'Go on from another link to the same file.', 'link', newLink),
      !j.torbox_only && line('Rename', j.rename ? 'It gets this name once it’s here.' : '', 'edit', rename),
      info.shows && !j.torbox_only && line('Show in folder', '', 'folder', showInFolder),
    ].filter(Boolean));
    $('d-does').hidden = !$('d-does').children.length;
  });
});

// ---------- when everything is done ----------

const THEN = { nothing: 'Nothing', sleep: 'Sleep', shutdown: 'Shut down' };
let then = { what: 'nothing' }, thenAt = 0, thenTimer = 0;
async function whenDone(what) {
  try {
    showThen(await api('POST', 'api/when-done', { what }));
  } catch (err) { sorry(err); showThen(then); }
}
function showThen(now) {
  then = now || { what: 'nothing' };
  const going = [...state.jobs.values()].some((j) => j.status === 'active' || j.status === 'queued');
  $('when-done').hidden = inApp() || !(going || then.what !== 'nothing');
  choices($('when-what'), Object.entries(THEN), then.what, whenDone);
  $('when-says').textContent = then.what === 'nothing' ? '' : 'For this time only. godl counts down 60 seconds first, so you can still stop it.';
  const counts = then.left !== undefined;
  if (counts) thenAt = Date.now() + then.left * 1000;
  if (counts && !thenTimer) {
    $('when-bar').replaceChildren(icon('moon'),
      el('div', {}, el('b', { text: 'Everything is done' }), el('span', {}, 'This computer ' + (then.what === 'sleep' ? 'goes to sleep' : 'shuts down') + ' in ', el('span', { class: 'n', id: 'when-left', 'aria-live': 'off' }), ' s')),
      button('Stop', '', () => whenDone('nothing')));
    thenTimer = setInterval(tickThen, 500);
  }
  if (!counts && thenTimer) { clearInterval(thenTimer); thenTimer = 0; }
  $('when-bar').hidden = !counts;
  if (counts) tickThen();
}
const tickThen = () => { $('when-bar').querySelector('.n').textContent = Math.max(0, Math.ceil((thenAt - Date.now()) / 1000)); };
onFeed.push((data) => showThen(data.when_done));

// ---------- numbered links ----------
//
// "photo[01-50].jpg" stands for 50 of them. godl says which; what's here only
// has to tell that there may be a range, as series.rs does.

const plain = new Set();      // links whose brackets mean nothing
const ranges = new Map();     // link -> {count, first, second, last} or {error}
function maybeRange(link) {
  const [, path] = /^(?:https?|ftps?|sftp):\/\/[^/?]+(.*)$/i.exec(link) || [];
  return !!path && /\[(\d{1,15}-\d{1,15}|[a-z]-[a-z]|[A-Z]-[A-Z])(:\d+)?\]/.test(path);
}
// The range in a link, if it's one and is wanted as that.
function rangeIn(link) {
  if (!maybeRange(link) || plain.has(link)) return null;
  const known = ranges.get(link);
  if (known) return known.count === 0 ? null : known;
  ranges.set(link, { asked: true });
  api('POST', 'api/numbered', { link }).catch((err) => ({ error: err.message })).then((r) => {
    ranges.set(link, r);
    renderNew();
    if (r.count === 0) lookUp();
  });
  return ranges.get(link);
}

// ---------- servers that want a login, and folders on them ----------

const logins = new Map();     // link -> the same with a login in it
const withLogin = (link) => logins.get(link) || link;
const loginIn = (link, user, password) => link.replace(/^([a-z]+:\/\/)(?:[^@/]*@)?/i, (_, scheme) => scheme + encodeURIComponent(user) + ':' + encodeURIComponent(password) + '@');
const userOf = (link) => { const m = /^[a-z]+:\/\/([^:@/]*)(?::[^@/]*)?@/i.exec(link); try { return m ? decodeURIComponent(m[1]) : ''; } catch { return ''; } };
const loginFields = (user) => [
  el('label', { class: 'field' }, el('span', { class: 'lab', text: 'Username' }), el('input', { type: 'text', value: user, spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off' })),
  el('label', { class: 'field' }, el('span', { class: 'lab', text: 'Password' }), el('input', { type: 'password', autocomplete: 'off' }))];
async function askLogin(link) {
  const fields = loginFields(userOf(link)), [user, password] = fields.map((f) => f.querySelector('input'));
  const answer = ask('Sign in to ' + hostOf(link), 'godl keeps this for the server, and shows it nowhere.', [['Sign in', true, 'cta']], [el('div', { class: 'well' }, ...fields)]);
  password.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); ask.close(true); } });
  return (await answer) && user.value.trim() ? loginIn(link, user.value.trim(), password.value) : '';
}

let folder = null;   // {of, off, list, sum}: which files of it are wanted
const folderFiles = () => (folder ? folder.of.folder.filter((f) => !folder.off.has(f.path)) : []);
// Whether the link is to one. All of a new one is wanted at first.
function isFolder() {
  const { of } = look;
  if (!of || !of.folder) folder = null; else if (!folder || folder.of !== of) folder = { of, off: new Set() };
  return !!folder;
}

// How many the links come to, where that's not one each. The form asks.
function ownCount(links) {
  if (isFolder()) {
    const some = folderFiles();
    return { what: count(some.length, 'file'), size: some.reduce((n, f) => n + Math.max(0, f.size), 0), none: !some.length };
  }
  if (look.of && (look.of.login || look.of.new_key)) return { what: '', size: 0, none: true };
  const all = links.map(rangeIn);
  if (!all.some(Boolean)) return null;
  return { what: count(all.reduce((n, r) => n + (r ? r.count || 0 : 1), 0), 'link'), size: 0, none: all.some((r) => r && !r.count) };
}

const shortName = (link) => { const s = link.replace(/[?#].*/, '').split('/').pop() || link; try { return decodeURIComponent(s); } catch { return s; } };
function rangeBox(link) {
  const r = ranges.get(link), off = plain.has(link);
  const says = off ? 'One file, with the brackets in its name.' : !r || r.asked ? 'Counting…' : r.error ? sentence({ message: r.error })
    : count(r.count, 'file') + ': ' + shortName(r.first) + (r.count > 2 ? ', ' + shortName(r.second) : '') + (r.count > 2 ? ' … ' : ', ') + shortName(r.last);
  const box = el('input', { type: 'checkbox' });
  box.checked = !off;
  box.addEventListener('change', () => { if (box.checked) plain.delete(link); else plain.add(link); renderNew(); look.key = ''; lookUp(); $('look-more').querySelector('input').focus(); });
  return el('label', { class: 'well line range' }, el('b', { text: 'Numbered files' }, el('small', { class: 'any', text: says })), box, el('i', { class: 'sw' }));
}
let moreIs = '';
onNew.push(() => {
  const links = newLinks(), box = $('look-more'), of = look.of, link = links[0];
  isFolder();
  // What's typed there isn't lost by drawing it again.
  const some = links.filter((l) => maybeRange(l) && (ranges.get(l) || {}).count !== 0), is = JSON.stringify([some.map((l) => [l, ranges.get(l), plain.has(l)]), of && [of.login, of.new_key, of.wrong, link], !!folder]);
  if (is !== moreIs || (folder && !folder.list)) {
    moreIs = is;
    box.replaceChildren(...some.map(rangeBox));
    if (of && of.login) {
      const fields = loginFields(userOf(withLogin(link))), [user, password] = fields.map((f) => f.querySelector('input'));
      const go_ = () => { if (!user.value.trim()) { user.focus(); return; } logins.set(link, loginIn(link, user.value.trim(), password.value)); look.key = ''; lookUp(); };
      for (const input of [user, password]) input.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); go_(); } });
      box.append(el('div', { class: 'well sign' }, ...fields, button('Sign in', '', go_)), el('p', { class: 'hint', text: 'godl keeps this for the server, and shows it nowhere.' }));
    } else if (of && of.new_key) {
      box.append(button('Trust the new key', 'check', async () => {
        try { await api('POST', 'api/server/trust', { link }); } catch (err) { sorry(err); }
        look.key = '';
        lookUp();
      }));
    } else if (folder) {
      const all = (v) => () => { folder.off = new Set(v ? [] : of.folder.map((f) => f.path)); renderNew(); };
      folder.list = fileList((f, v) => { if (!f) renderNew(); else if (v) folder.off.delete(f.path); else folder.off.add(f.path); });
      folder.sum = el('strong');
      box.append(el('div', { class: 'well d-files' }, el('div', { class: 'f-head' }, folder.sum, button('All', '', all(true), 'quiet'), button('None', '', all(false), 'quiet')), ...folder.list.nodes),
        of.more ? el('p', { class: 'hint', text: 'There’s more in it than this. Add a link to a folder further in for the rest.' }) : '');
    }
  }
  if (!folder) return;
  folder.sum.textContent = folderFiles().length + ' of ' + count(of.folder.length, 'file');
  folder.list.show(of.folder.map((f) => ({ path: f.path, length: Math.max(0, f.size) })), (f) => !folder.off.has(f.path));
});
onForm.push((body) => {
  body.numbered = body.links.filter((l) => rangeIn(l));
  if (folder && body.links.length === 1) body.pick = folderFiles().map((f) => f.path);
  body.links = body.links.map(withLogin);
});

// ---------- opened with godl ----------
//
// "godl open" leads here with a magnet link, or with the name of a .torrent
// it has put among godl's files. It's filled in, and nothing more.

async function takeOpened() {
  const [, what] = /^#open=(.+)$/.exec(location.hash) || [];
  if (!what) return;
  history.replaceState(history.state, '', here.hash || '#downloads');
  let link = '';
  try { link = decodeURIComponent(what); } catch { return; }
  if (/^magnet:\?/i.test(link)) { fromApp(takeLinks)(link); return; }
  try {
    const { path } = await api('GET', 'api/torrent/kept?name=' + encodeURIComponent(link));
    fromApp(() => {
      if (!given.some((g) => g.path === path)) given.push({ name: link.replace(/^[0-9a-f]{8}-/, ''), path });
      renderGiven();
      go('#new');
      linksChanged();
    })();
  } catch (err) { sorry(err); }
}
window.addEventListener('hashchange', takeOpened);

// Whether they open here from other programs.
function showOpens(who) {
  $('card-open').hidden = !who.possible;
  $('s-open').checked = who.on;
  $('s-open-says').textContent = who.on || !who.other ? 'From your browser and from folders.' : '“' + who.other + '” opens them now.';
}
const seeOpens = () => api('GET', 'api/open-with').then(showOpens).catch(() => {});
$('s-open').addEventListener('change', async () => {
  const on = $('s-open').checked;
  try {
    let r = await api('POST', 'api/open-with', { on });
    if (r.ask !== undefined) {
      const yes = await ask('Open them in godl?', '“' + r.ask + '” opens them now. If you turn this off again, it gets them back.', [['Open them in godl', true, 'cta']]);
      r = await api(yes ? 'POST' : 'GET', 'api/open-with', yes ? { on, sure: true } : undefined);
    }
    showOpens(r);
  } catch (err) { sorry(err); seeOpens(); }
});

onStart.push(() => {
  takeOpened();
  seeOpens();
});

Object.assign(window, { rangeIn, withLogin, ownCount });
})();
