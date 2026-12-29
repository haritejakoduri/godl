'use strict';

// Choosing a folder, by going through those there are: for what's
// downloaded, for what's shared and for each kind of file. On Android it
// also asks for "All files access", and only for a folder that needs it.

const cutEnd = (path) => (path || '').replace(/[\\/]+$/, '') || path || '';
const sameDir = (a, b) => cutEnd(a) === cutEnd(b);
const inDir = (path, dir) => sameDir(path, dir) || (path.indexOf(cutEnd(dir)) === 0 && /^[\\/]/.test(path.slice(cutEnd(dir).length)));

// ---------- what Android allows ----------

// What the app says of it: {asks, allowed}. Nothing if it isn't the app that
// shows the page, which then can't ask either.
let filesAccess = null, backFromAndroid = null;
window.godlFolders = (now, back) => {
  filesAccess = now;
  if (back && backFromAndroid) backFromAndroid(now.allowed);
};
// Whether godl can only use it with "All files access". It may save to
// Download and Documents without, but sees nothing there that other apps made.
function needsAccess(path, share) {
  if (!filesAccess || !filesAccess.asks || filesAccess.allowed) return false;
  const { downloads, usual_downloads: usual } = state.info, free = /^\/storage\/emulated\/\d+\/(Download|Documents)(\/|$)/;
  if (!share) return !free.test(path);
  // What's in these is godl's own, unless it's one that everything saves to.
  return !(usual && inDir(path, usual)) && !(inDir(path, downloads) && free.test(downloads) && !/\/(Download|Documents)\/?$/.test(downloads));
}
const askAndroid = () => new Promise((done) => {
  backFromAndroid = (allowed) => { backFromAndroid = null; done(allowed); };
  location.href = 'godl-folders:';
});

// ---------- the chooser ----------

// Answers with a folder, "" for the usual one, or nothing if it's to stay.
// `how` may have `share`, if it's for others to see, and a `note` to show.
async function pickFolder(title, now, usual = state.info.downloads, how = {}) {
  // Those that were opened, the one on show last. Each takes a step in the
  // history, for Back to go through them.
  const steps = [];
  let open = true, turn = 0, began = '';
  const top = () => steps[steps.length - 1];

  const up = round('Up one folder', 'back', () => goOut());
  const name = el('h3', { tabindex: '-1' }), where = el('p', { class: 'crumbs' });
  const used = el('div', { class: 'f-used', hidden: true }), list = el('div', { class: 'f-list' });
  const says = el('p', { class: 'f-says' }), wrong = el('p', { class: 'msg err', role: 'alert' });
  const does = el('div', { class: 'f-does' });
  const use = button('Open a folder first', '', () => (top().allow ? toAndroid() : choose()), 'cta');
  const box = el('div', { class: 'folders' }, el('div', { class: 'path' }, up, el('div', {}, name, where)), used, el('div', { class: 'well' }, list), wrong, does, says);

  const finish = (dir) => ask.close({ dir: sameDir(dir, usual) ? '' : dir });
  function choose() {
    const { path } = top();
    if (needsAccess(path, how.share)) allow(() => { if (how.share || top().writable) finish(path); }); else finish(path);
  }

  // Asks for a folder, and says what's wrong if it can't be had.
  async function get(path, make) {
    const mine = ++turn;
    list.setAttribute('aria-busy', 'true');
    say(wrong, '');
    try {
      const f = make ? await api('POST', 'api/folders', make) : await api('GET', 'api/folders?path=' + encodeURIComponent(path));
      return open && mine === turn ? f : null;
    } catch (err) {
      if (open && mine === turn) say(wrong, sentence(err), 'err');
      return null;
    } finally { if (mine === turn) list.removeAttribute('aria-busy'); }
  }

  // One step on, which Back takes again.
  function goIn(step) {
    steps.push(step);
    openLayer(() => {
      const was = steps.pop();
      if (!open) return;
      turn++;
      list.removeAttribute('aria-busy');
      draw(was.path);
      // There may be a new one in it. But not if it all closes just now.
      setTimeout(() => { if (open && !was.allow) again(); });
    });
    draw();
  }
  async function again() {
    const at = top(), f = at.allow ? null : await get(at.path);
    if (!f || top() !== at || does.querySelector('input')) return;
    const on = list.contains(document.activeElement) && document.activeElement.dataset.path;
    steps[steps.length - 1] = f;
    draw(on, !on);
  }
  async function enter(path) {
    const f = await get(path);
    if (f) goIn(f);
  }
  // Up, by way of Back if that leads there; as goUp does it.
  async function goOut() {
    const { path, parent, allow: asks } = top(), before = steps[steps.length - 2];
    if (asks || (before && before.path === parent)) { closeLayer(); return; }
    const f = await get(parent);
    if (!f) return;
    steps[steps.length - 1] = f;
    draw(path);
  }

  // Explains it before Android's own page for it comes up.
  const allow = (then) => goIn({ allow: true, path: top().path, then });
  async function toAndroid() {
    const step = top();
    use.disabled = true;
    const allowed = await askAndroid();
    if (!open || top() !== step) return;
    await closeLayer();
    if (!allowed) { say(wrong, 'godl isn’t allowed to use this folder, so nothing has changed.', 'err'); return; }
    // It can be more now.
    await again();
    if (open) step.then();
  }

  // A line to write in, in place of the buttons below the list.
  function write(label, value, act, done) {
    const own = el('input', { type: 'text', 'aria-label': label, spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off' });
    own.value = value;
    const go = () => { if (own.value.trim()) done(own.value.trim()); };
    own.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') { e.preventDefault(); go(); }
      // Only this is given up, and not all of it.
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); say(wrong, ''); buttons(); does.firstElementChild.focus(); }
    });
    does.replaceChildren(el('div', { class: 'well f-own' }, own), button(act, '', go));
    own.focus();
    own.select();
  }
  function newFolder(called = 'New folder') {
    const { path } = top();
    if (needsAccess(path)) { allow(() => newFolder(called)); return; }
    write('Name of the new folder', called, 'Make', async (own) => {
      const f = await get('', { parent: path, name: own });
      if (f) goIn(f);
    });
  }
  function typePath() {
    write('Path of the folder', top().path, 'Open', async (own) => {
      const path = cutEnd(own), f = await get(path);
      if (f) { goIn(f); return; }
      // One that isn't there yet can be made, if there's a folder for it.
      const why = wrong.textContent, into = path.replace(/[\\/][^\\/]*$/, '');
      if (!open || !why || into === path || !/^([\\/]|[a-z]:)/i.test(path)) return;
      const near = await get(/^[a-z]:$/i.test(into) ? into + '\\' : into || '/');
      if (near && !near.folders.some((d) => sameDir(d.path, path))) {
        goIn(near);
        newFolder(base(path));
      }
      if (open && !top().allow) say(wrong, why, 'err');
    });
  }
  function buttons() {
    does.replaceChildren(...[
      top().path && button('New folder', 'plus', () => newFolder()),
      // On an iPhone it's all inside one folder, whose own path says nothing.
      !onIphone() && button('Type a path', '', typePath),
    ].filter(Boolean));
  }

  const picture = (f) => (f.kind === 'home' ? 'person' : f.kind !== 'drive' ? 'folder' : f.path === '/' ? 'laptop' : /^\/storage\/emulated/.test(f.path) ? 'phone' : 'server');
  const line = (f) => el('button', { type: 'button', class: 'line', 'data-path': f.path, onclick: () => enter(f.path) }, icon(picture(f)), el('b', { text: f.name }), icon('next'));

  // Shows the last of the steps. Coming out of a folder, `from` says which.
  function draw(from, still) {
    const f = top(), asking = !!f.allow;
    box.classList.toggle('f-asks', asking);
    say(wrong, '');
    up.hidden = !asking && (f.parent === null || f.parent === undefined);
    up.title = asking ? 'Back' : 'Up one folder';
    up.setAttribute('aria-label', up.title);
    if (asking) {
      name.textContent = 'Android has to allow this folder';
      where.textContent = shownDir(f.path);
      says.textContent = (how.share ? 'Without that, godl can only share the files it saved itself.' : 'Without that, godl can only save in Download and Documents.')
        + ' Turn on “All files access” on the next screen, then come back here.';
      says.className = 'f-says';
      use.disabled = false;
      use.textContent = 'Go on';
      name.focus({ preventScroll: true });
      return;
    }
    const needs = !!f.path && needsAccess(f.path, how.share), can = how.share || f.writable || needs;
    name.textContent = !f.path ? 'Where to look' : onIphone() ? folderName(f.path) : f.name || f.path;
    where.replaceChildren(...(f.path ? [shownDir(f.path), ...(f.free > 0 ? [el('span', { text: ' · ' + bytes(f.free) + ' free' })] : [])] : []));

    // Where it began, and where there's nothing else to go by.
    const before = f.path && f.path !== began ? [] : usedFolders().filter((d) => !sameDir(d, f.path) && (!onIphone() || inDir(d, state.info.usual_downloads)));
    const twice = (d) => before.filter((o) => base(o) === base(d)).length > 1;
    used.hidden = !before.length;
    used.replaceChildren(el('span', { class: 'lab', text: 'Used before' }), el('div', { class: 'f-chips' }, ...before.map((d) =>
      el('button', { type: 'button', class: 'chip', title: shownDir(d), text: twice(d) ? shownDir(d).split(/[\\/]/).slice(-2).join(' / ') : base(d) || d, onclick: () => enter(d) }))));

    list.replaceChildren(...f.folders.map(line), ...(f.folders.length ? [] : [el('p', { text: 'No folders in here. You can use this one, or make a new one.' })]),
      ...(f.more ? [el('p', { text: 'There are more than fit here. Type the path of one that’s missing.' })] : []));
    buttons();

    says.textContent = !f.path ? how.note || '' : needs ? 'Android will ask you to allow this folder.' : !can ? f.note || 'godl can’t save anything in this folder. Choose another one.'
      : how.share && f.whole ? 'This shares everything in it. godl asks again before it starts.' : f.note || how.note || '';
    says.className = f.path && (needs || !can || (how.share && f.whole)) ? 'f-says bad' : 'f-says';
    use.disabled = !f.path || !can;
    use.textContent = !f.path ? 'Open a folder first' : how.share ? 'Share “' + name.textContent + '”' : 'Save here';
    if (still) return;
    const was = from && [...list.children].find((b) => b.dataset.path === from);
    if (was) was.scrollIntoView({ block: 'nearest' }); else list.scrollTop = 0;
    (was || name).focus({ preventScroll: true });
  }
  list.addEventListener('keydown', (e) => {
    const all = [...list.querySelectorAll('button')], i = all.indexOf(e.target);
    const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
    if (i < 0 || to === undefined || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    if (all[to]) all[to].focus();
  });

  const over = ask(title, '', [], [box]).then((what) => { open = false; return what && what.dir; });
  const back = now && !sameDir(now, usual) && button('Use the usual folder', '', () => finish(usual));
  if (back) back.title = shownDir(usual);
  $('ask-acts').prepend(...[use, back].filter(Boolean));

  // Where it is now. That may be gone, or not be there yet.
  steps.push({ path: '', parent: null, folders: [] });
  use.disabled = true;
  up.hidden = true;
  let why = '';
  for (const path of [now || usual, state.info.downloads, '']) {
    const f = await get(path);
    if (!open) break;
    if (f) { steps[0] = f; began = f.path; draw(); break; }
    // A folder for one kind isn't there before the first of them is.
    if (now || path === state.info.downloads || !path) why = why || wrong.textContent;
  }
  if (open && why) say(wrong, why, 'err');
  return over;
}
