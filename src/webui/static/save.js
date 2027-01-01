'use strict';

// Saves what was started from this browser on the device it runs on, once
// godl has it: for a phone or a computer without godl of its own. It's up
// to each browser, and asked of none on the computer godl runs on, nor of
// the apps, where the files are already.

const S = {
  on: false,
  jobs: {},             // those started here: id -> 1, or 2 once they're saved
  not: new Set(),       // had come before this page was opened, or can't be had
  busy: false,
  timer: null,
};
const MOST_JOBS = 200;
const SAVED = 'godl-saved';
const elsewhere = () => !inApp() && !/^(localhost|127\.[\d.]+|\[::1\])$/i.test(location.hostname);

// Kept apart from the other choices: several tabs write it.
function readSaves() {
  try {
    const kept = JSON.parse(localStorage.getItem(SAVED) || '{}');
    S.on = !!kept.on;
    S.jobs = kept.jobs || {};
  } catch { /* as they were */ }
}
function changeSaves(change) {
  readSaves();
  change();
  S.jobs = Object.fromEntries(Object.entries(S.jobs).slice(-MOST_JOBS));
  try { localStorage.setItem(SAVED, JSON.stringify({ on: S.on, jobs: S.jobs })); } catch { /* until it's closed, then */ }
}
window.addEventListener('storage', (e) => { if (e.key === SAVED) { readSaves(); showSaves(); } });
const toSave = () => Object.keys(S.jobs).filter((id) => S.jobs[id] === 1 && !S.not.has(id));
const moment = (ms) => new Promise((go) => setTimeout(go, ms));

function showSaves() {
  $('l-save').hidden = !elsewhere();
  $('s-save').checked = S.on;
}
$('s-save').addEventListener('change', (e) => {
  const on = e.target.checked;
  // From now on, and not all that ever was.
  if (on) toSave().filter((id) => { const j = state.jobs.get(id); return !j || ready(j); }).forEach(leaveOut);
  changeSaves(() => (S.on = on));
  if (on) mayAsk();
  saveReady();
});
const mayAsk = () => toast('Your browser may ask whether this page may save several files. Allow it.');

function leaveOut(id) {
  S.not.add(id);
  try { sessionStorage.setItem(SAVED, JSON.stringify([...S.not].slice(-MOST_JOBS))); } catch { /* until it's closed, then */ }
}

// ---------- what's started ----------

onStarted.push((ids, byForm) => {
  if (!elsewhere() || !ids.length) return;
  changeSaves(() => ids.forEach((id) => (S.jobs[id] = 1)));
  if (byForm && !S.on && !prefs.savesOffered) setTimeout(offerSaves, 600);
});

// Once ever, where it's of use for the first time.
function offerSaves() {
  if (S.on) return;
  prefs.savesOffered = true;
  savePrefs();
  const yes = el('button', { type: 'button', class: 'chip', text: 'Yes' });
  const t = el('div', { class: 'gl toast offer', role: 'status' }, icon('download'), el('span', { text: 'Save what you start here on this device too, once it’s ready?' }), yes,
    round('No', 'close', () => t.remove()));
  yes.addEventListener('click', () => {
    t.remove();
    changeSaves(() => (S.on = true));
    showSaves();
    mayAsk();
    saveReady();
  });
  $('toasts').append(t);
  setTimeout(() => t.remove(), 20000);
}

// ---------- and saved ----------

// Of several tabs only the one that wrote last goes on.
async function claim(id) {
  const key = SAVED + ' ' + id, mine = String(Math.random());
  try {
    if (localStorage.getItem(key)) return false;
    localStorage.setItem(key, mine);
    await moment(400);
    const won = localStorage.getItem(key) === mine;
    if (won) changeSaves(() => (S.jobs[id] = 2));
    // Those that were later see that it's saved.
    setTimeout(() => { if (won) localStorage.removeItem(key); }, 5000);
    return won;
  } catch { S.jobs[id] = 2; return true; }
}

async function saveReady() {
  if (S.busy || !S.on || !elsewhere()) return;
  S.busy = true;
  try {
    readSaves();
    for (const id of toSave()) {
      const j = state.jobs.get(id);
      // Out of sight there's no news, so it's asked for by itself.
      if (!document.hidden && j && !isHere(j)) continue;
      let r;
      try { r = await api('GET', 'api/jobs/' + encodeURIComponent(id) + '/saves'); } catch { if (!document.hidden && !j) leaveOut(id); continue; }
      if (!r.ready || !(await claim(id))) continue;
      const name = j ? jobName(j) : 'What you downloaded';
      if (!r.count) { toast('“' + name + '” is no longer where godl saved it', true); continue; }
      if (r.count > r.files.length) {
        toast('“' + name + '” is ' + r.count + ' files, too many for a browser to save one by one. Share its folder in godl to get them.', true);
        continue;
      }
      toast(r.count === 1 ? 'Saving “' + base(r.files[0].name) + '” on this device' : 'Saving ' + r.count + ' files on this device');
      for (const f of r.files) {
        const a = el('a', { href: 'api/jobs/' + encodeURIComponent(id) + '/save?file=' + encodeURIComponent(f.name), download: base(f.name), hidden: true });
        document.body.append(a);
        a.click();
        a.remove();
        // Browsers drop one that comes right after another.
        await moment(1500);
      }
    }
  } finally { S.busy = false; }
}

// By hand, whatever is chosen above: all of a download, or one file of it.
// Several come as one zip, as phones only take one at a time.
async function saveHere(id, file) {
  const to = 'api/jobs/' + encodeURIComponent(id) + '/save?' + (file ? 'file=' + encodeURIComponent(file) : 'all=1');
  let r;
  // What went wrong would otherwise be saved in its place, or take the page's.
  try { r = await fetch(to, { method: 'HEAD' }); } catch { toast('Can’t reach godl. Is it still running?', true); return; }
  if (!r.ok) { toast(r.status === 404 ? 'It’s no longer where godl saved it' : 'It couldn’t be saved. Open this page anew and try again.', true); return; }
  if (!file && S.jobs[id] === 1) changeSaves(() => (S.jobs[id] = 2));
  const a = el('a', { href: to, download: '', hidden: true });
  document.body.append(a);
  a.click();
  a.remove();
  toast(/iPhone|iPad/.test(navigator.userAgent) ? 'Your browser may ask first. Then it’s in the Files app, under Downloads.' : 'It’s on its way to this device. Look in your browser’s downloads.');
}

let first = true;
onFeed.push(() => {
  if (!elsewhere()) return;
  if (first) {
    first = false;
    // A page that's opened anew leaves what came meanwhile; one that the
    // browser had put aside goes on.
    let kept = null;
    try { kept = JSON.parse(sessionStorage.getItem(SAVED)); } catch { /* as if new */ }
    if (kept) kept.forEach((id) => S.not.add(id));
    else {
      leaveOut('');
      toSave().filter((id) => { const j = state.jobs.get(id); return !j || ready(j); }).forEach(leaveOut);
    }
  }
  if (S.on && toSave().some((id) => { const j = state.jobs.get(id); return !j || isHere(j); })) saveReady();
});
document.addEventListener('visibilitychange', () => {
  clearInterval(S.timer);
  if (document.hidden && S.on && elsewhere()) S.timer = setInterval(() => { if (toSave().length) saveReady(); }, 15000);
});
onStart.push(() => { readSaves(); showSaves(); });
