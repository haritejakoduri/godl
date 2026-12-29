// What the page of a shared folder does beyond its links and its form: it
// says what's chosen, and adds and deletes where that's allowed. Files go
// by way of /dav/, as they would for any other program.
'use strict';

const root = document.documentElement;
root.classList.add('js');   // before anything is drawn

// Sizes and times as src/format.rs writes them.
function bytes(n) {
  if (n < 1024) return n + '\u00a0B';
  let i = -1;
  do { n /= 1024; i++; } while (n >= 1024 && i < 5);
  return n.toFixed(n < 99.95 ? 1 : 0) + '\u00a0' + 'KMGTPE'[i] + 'iB';
}
function left(s) {
  const m = Math.floor((s + 30) / 60);
  if (s < 100) return Math.max(1, Math.round(s)) + ' s left';
  if (m < 100) return m + ' min left';
  return Math.floor(m / 60) + ' h ' + (m % 60 ? (m % 60) + ' min ' : '') + 'left';
}
const count = (n, one) => n + ' ' + one + (n === 1 ? '' : 's');
const last = (path) => path.split('/').pop();
const dav = (path) => '/dav/' + path.split('/').map(encodeURIComponent).join('/');
const GONE = 'The computer that shares this can’t be reached.';
const OTHER = 'Another folder is shared here now.';

document.addEventListener('DOMContentLoaded', () => {
  const $ = (id) => document.getElementById(id);
  const form = document.forms[0];
  const boxes = () => [...form.querySelectorAll('[name=f]')];
  const chosen = () => boxes().filter((b) => b.checked);
  // Has godl refuse it once another folder is shared at this address.
  const at = document.getElementById('at').value, here = { 'X-Godl-Folder': at };
  const isFolder = (box) => !!box.closest('.row').querySelector('.in-to');

  function toast(text, bad) {
    const t = document.createElement('p');
    t.className = bad ? 'gl toast err' : 'gl toast';
    t.textContent = text;
    t.addEventListener('click', () => t.remove());
    $('toasts').append(t);
    setTimeout(() => t.remove(), bad ? 9000 : 4000);
  }

  // ---------- choosing ----------

  function sum() {
    if (!$('what')) return;   // nothing in it
    const all = boxes(), on = all.filter((b) => b.checked), n = on.length;
    document.body.classList.toggle('some', n > 0);
    $('what').textContent = n ? n + ' chosen' : 'Everything';
    $('how').textContent = !n ? $('how').dataset.whole
      : on.every((b) => b.dataset.n) ? bytes(on.reduce((s, b) => s + +b.dataset.n, 0)) : 'As one zip';
    $('none').hidden = !n;
    if ($('delete')) $('delete').hidden = !n;
    $('all').textContent = n === all.length ? 'None' : 'All';
  }
  function setAll(on) {
    for (const b of boxes()) b.checked = on;
    sum();
  }
  // A browser may tick again what was ticked before one came back.
  window.addEventListener('pageshow', sum);
  sum();

  // With Shift held, all from the last one touched.
  let before = null, shift = false;
  document.addEventListener('pointerdown', (e) => { shift = e.shiftKey; root.classList.remove('keys'); }, true);
  document.addEventListener('keydown', (e) => {
    shift = e.shiftKey;
    root.classList.add('keys');
    if (e.key === 'Escape' && !$('ask').hasAttribute('open')) setAll(false);
  }, true);
  document.addEventListener('mousedown', (e) => { if (e.shiftKey && e.target.name === 'f') e.preventDefault(); });
  form.addEventListener('change', (e) => {
    const box = e.target;
    if (box.id === 'files') {
      add([...box.files]);
      box.value = '';
    }
    if (box.name !== 'f') return;
    const all = boxes(), a = all.indexOf(before), b = all.indexOf(box);
    if (shift && a >= 0) for (let i = Math.min(a, b); i <= Math.max(a, b); i++) all[i].checked = box.checked;
    before = box;
    sum();
  });

  // One file by itself needs no zip, and by its own address a browser can
  // go on with it where a connection broke.
  let saved = 0;
  form.addEventListener('submit', (e) => {
    saved = Date.now();
    const on = chosen();
    if (on.length !== 1 || isFolder(on[0])) return;
    e.preventDefault();
    const a = document.createElement('a');
    a.href = dav(on[0].value);
    a.download = last(on[0].value);
    document.body.append(a);
    a.click();
    a.remove();
  });

  const does = { all: () => setAll(boxes().some((b) => !b.checked)), none: () => setAll(false), delete: remove, 'coming-stop': stop };
  document.addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (b && does[b.id]) does[b.id]();
  });

  // The folder as it is now, with what's chosen still chosen.
  async function refresh() {
    const r = await fetch(location.href).catch(() => null);
    if (!r) { toast(GONE, true); return; }
    if (!r.ok) { location.reload(); return; }
    const now = new DOMParser().parseFromString(await r.text(), 'text/html'), was = new Set(chosen().map((b) => b.value));
    if (now.getElementById('at').value !== at) {
      toast(OTHER, true);
      setTimeout(() => location.assign('/'), 3000);
      return;
    }
    for (const id of ['top', 'list', 'foot']) $(id).replaceWith(document.adoptNode(now.getElementById(id)));
    for (const b of boxes()) b.checked = was.has(b.value);
    sum();
  }

  // ---------- deleting ----------

  function ask(title, text) {
    const d = $('ask');
    $('ask-title').textContent = title;
    $('ask-text').textContent = text;
    return new Promise((done) => {
      const end = (yes) => {
        if (d.close) d.close(); else d.removeAttribute('open');
        done(yes);
      };
      $('ask-yes').onclick = () => end(true);
      $('ask-no').onclick = () => end(false);
      d.oncancel = (e) => { e.preventDefault(); end(false); };
      d.onclick = (e) => { if (e.target === d) end(false); };
      if (d.showModal) d.showModal(); else d.setAttribute('open', '');
    });
  }

  async function remove() {
    const on = chosen(), n = on.length, folders = on.filter(isFolder).length;
    const what = [folders && count(folders, 'folder'), n > folders && count(n - folders, 'file')].filter(Boolean).join(' and ');
    const it = n === 1 ? 'It’s' : 'They’re';
    const yes = await ask(n === 1 ? 'Delete “' + last(on[0].value) + '”?' : 'Delete ' + what + '?',
      it + ' gone for everyone then' + (folders ? ', with everything inside' : '') + ', and can’t be brought back.');
    if (!yes) return;
    const wait = (busy) => $('foot').querySelectorAll('button').forEach((b) => { b.disabled = busy; });
    wait(true);
    const stayed = [];
    let gone = false;   // nor will the rest get through, then
    for (const b of on) {
      const r = gone ? null : await fetch(dav(b.value), { method: 'DELETE', headers: here }).catch(() => null);
      gone = !r;
      // 207 means that some of what's in a folder is still there.
      if (!r || r.status === 207 || (!r.ok && r.status !== 404)) stayed.push(last(b.value));
    }
    await refresh();
    wait(false);
    if (stayed.length) toast((stayed.length === 1 ? '“' + stayed[0] + '”' : count(stayed.length, 'thing')) + ' couldn’t be deleted.', true);
    else toast(n === 1 ? 'Deleted' : what + ' deleted');
  }

  // ---------- adding ----------

  let adding = null;   // {files, at, all, sent, since, stopped, now}
  const sized = (files) => files.reduce((s, f) => s + f.size, 0);

  async function add(files) {
    if (!files.length) return;
    if (adding) {
      adding.files.push(...files);
      adding.all += sized(files);
      return;
    }
    const a = adding = { files, at: 0, all: sized(files), sent: 0, since: Date.now(), stopped: false, now: null };
    const failed = [];
    let added = '', n = 0, why = '';
    $('coming').hidden = false;
    $('coming').scrollIntoView({ block: 'nearest' });
    root.classList.add('flowing');
    for (; a.at < a.files.length && !a.stopped; a.at++) {
      const f = a.files[a.at];
      far(0);
      try {
        added = await send(f);
        n++;
      } catch (err) {
        if (a.stopped) break;
        failed.push(f.name);
        why = err.message;
        if (why === GONE) break;
      }
      a.sent += f.size;
    }
    adding = null;
    $('coming').hidden = true;
    $('fill').removeAttribute('style');   // the next one starts empty
    root.classList.remove('flowing');
    if (why !== GONE) await refresh();
    if (n) toast(n === 1 ? '“' + added + '” added' : count(n, 'file') + ' added');
    if (failed.length) toast((failed.length === 1 ? '“' + failed[0] + '” wasn’t' : failed.length + ' files weren’t') + ' added. ' + why, true);
  }
  function stop() {
    adding.stopped = true;
    if (adding.now) adding.now.abort();
  }
  function far(part) {
    const { files, at, all, sent, since } = adding, n = files.length, done = all ? Math.min(1, (sent + part) / all) : 0, t = (Date.now() - since) / 1000;
    $('coming-name').textContent = 'Adding ' + (n === 1 ? files[0].name : count(n, 'file'));
    $('coming-far').textContent = [Math.floor(done * 100) + '%', n > 1 && at + 1 + ' of ' + n, t > 2 && done > 0 && left(t / done - t)].filter(Boolean).join(' · ');
    $('fill').style.transform = 'translateX(' + Math.round((done - 1) * $('coming').clientWidth) + 'px)';
  }

  // Each goes under a name of its own until it's whole, so that half a file
  // never passes for one, and then never over what's there already.
  async function send(f) {
    const dir = $('dir').value && $('dir').value + '/', tmp = dir + [...f.name].slice(0, 50).join('') + '.' + Math.random().toString(36).slice(2, 8) + '.part';
    try {
      await put(f, tmp);
      for (let i = 1; ; i++) {
        const name = i === 1 ? f.name : f.name.replace(/(\.[^.]*)?$/, (ext) => ' (' + i + ')' + ext);
        const r = await fetch(dav(tmp), { method: 'MOVE', headers: { ...here, Destination: dav(dir + name), Overwrite: 'F' } }).catch(() => null);
        if (r && r.ok) return name;
        if (!r || r.status !== 412 || i === 99) throw new Error(whyNot(r ? r.status : 0));
      }
    } catch (err) {
      fetch(dav(tmp), { method: 'DELETE', headers: here }).catch(() => {});
      throw err;
    }
  }
  function put(f, to) {
    return new Promise((done, fail) => {
      const x = adding.now = new XMLHttpRequest();
      x.open('PUT', dav(to));
      x.setRequestHeader('If-None-Match', '*');
      x.setRequestHeader('X-Godl-Folder', at);
      // A picture keeps the day it was taken.
      if (f.lastModified > 0) x.setRequestHeader('X-OC-MTime', Math.floor(f.lastModified / 1000));
      x.upload.onprogress = (e) => { if (adding) far(e.loaded); };
      x.onload = () => (x.status < 300 ? done() : fail(new Error(whyNot(x.status))));
      x.onabort = () => fail(new Error());
      // One that says no while the file is still on its way hangs up, which
      // looks the same as not being there.
      x.onerror = async () => fail(new Error(whyNot(await fetch(location.href).then((r) => (r.ok ? 500 : r.status), () => 0))));
      x.send(f);
    });
  }
  const whyNot = (status) => ({
    0: GONE, 401: 'This page has to sign in again: reload it.', 403: 'That isn’t allowed here.', 410: OTHER, 507: 'There’s no room left for it.',
  })[status] || 'It couldn’t be saved there.';

  window.addEventListener('beforeunload', (e) => {
    // A download from here counts as leaving, too.
    if (!adding || Date.now() - saved < 1000) return;
    e.preventDefault();
    e.returnValue = '';
  });

  let dragging = 0;
  const brings = (e) => $('add') && e.dataTransfer && [...e.dataTransfer.types].includes('Files');
  document.addEventListener('dragover', (e) => {
    if (!brings(e)) return;
    e.preventDefault();
    $('dropzone').textContent = 'Drop files here to add them to “' + document.title + '”';
    $('dropzone').hidden = false;
    clearTimeout(dragging);
    dragging = setTimeout(() => ($('dropzone').hidden = true), 300);   // left the window
  });
  document.addEventListener('drop', (e) => {
    if (!brings(e)) return;
    e.preventDefault();
    $('dropzone').hidden = true;
    const items = [...e.dataTransfer.items].filter((i) => i.kind === 'file');
    const isDir = (i) => { const entry = i.webkitGetAsEntry && i.webkitGetAsEntry(); return !!entry && entry.isDirectory; };
    if (items.some(isDir)) toast('Folders can’t be added here: open them and choose the files inside.', true);
    add(items.filter((i) => !isDir(i)).map((i) => i.getAsFile()).filter(Boolean));
  });
});
