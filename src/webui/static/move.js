'use strict';

// Backups, and godl away from home.

const moveCard = (title, ...more) => el('section', { class: 'gl card set' }, title ? el('h2', { text: title }) : null, ...more);
const mvNote = (text) => el('p', { class: 'by-the-way', text });
const mvList = (all) => el('ul', { class: 'mv-list' }, ...all.map((text) => el('li', { text })));
const mvPassword = (label, now) => {
  const input = el('input', { type: 'password', autocomplete: now ? 'current-password' : 'new-password' });
  return { input, box: el('label', { class: 'well field' }, el('span', { class: 'lab', text: label }), input) };
};
// Something to choose, with a tick at its end.
function mvChoice(title, small, on, change) {
  const box = el('input', { type: 'checkbox', onchange: () => change(box.checked) });
  box.checked = on;
  return el('label', { class: 'line' }, el('b', {}, title, small ? el('small', { text: small }) : null), box, tick());
}

// ---------- making one ----------

const BACKUP_PARTS = [
  ['settings', 'Settings and folders', ''],
  ['follows', 'Channels and feeds', 'With the videos that aren’t new any more'],
  ['history', 'History and what you watched', 'So nothing downloads twice'],
  ['servers', 'Servers and TV channels', ''],
];
let mvWanted, mvSecrets;

addPage('settings', 'backup', {
  title: 'Back up',
  open() {
    mvWanted = new Set(BACKUP_PARTS.map(([id]) => id));
    mvSecrets = false;
    drawBackup();
  },
  // A password that was typed in doesn't stay on the page.
  close: () => $('settings-backup').replaceChildren(),
});

function drawBackup() {
  const first = mvPassword('Password for this file'), again = mvPassword('The same again'), msg = el('p', { class: 'msg', role: 'status' });
  const fields = el('div', { class: 'fields', hidden: !mvSecrets }, first.box, again.box,
    el('p', { class: 'hint', text: 'At least 8 characters. The file is of no use without it, and nobody can get it back for you.' }));
  const box = el('input', { type: 'checkbox', onchange: () => {
    mvSecrets = box.checked;
    fields.hidden = !mvSecrets;
    says.textContent = secretsWords();
    if (mvSecrets) first.input.focus();
  } });
  box.checked = mvSecrets;
  const secretsWords = () => (mvSecrets ? 'Included, and the file is locked with a password you choose' : 'Left out. You type them in again on the other device');
  const says = el('small', { text: secretsWords() });
  const save = el('button', { type: 'submit', class: 'cta' }, 'Save the file');
  const form = el('form', { autocomplete: 'off', onsubmit: async (e) => {
    e.preventDefault();
    const password = mvSecrets ? first.input.value : '';
    if (!mvWanted.size) { say(msg, 'Tick at least one.', 'err'); return; }
    if (mvSecrets && [...password].length < 8) { say(msg, 'The password needs at least 8 characters.', 'err'); first.input.focus(); return; }
    if (mvSecrets && password !== again.input.value) { say(msg, 'Those two aren’t the same.', 'err'); again.input.focus(); return; }
    save.disabled = true;
    say(msg, 'Making it…');
    try { await saveBackup(await api('POST', 'api/backup', { parts: [...mvWanted], password })); } catch (err) { say(msg, sentence(err), 'err'); }
    save.disabled = false;
  } },
  moveCard('What goes in', ...BACKUP_PARTS.map(([id, title, small]) => mvChoice(title, small, mvWanted.has(id), (on) => { if (on) mvWanted.add(id); else mvWanted.delete(id); }))),
  moveCard('', el('label', { class: 'line' }, el('b', {}, 'Passwords and sign-ins', says), box, el('i', { class: 'sw' })), fields),
  msg, save);
  $('settings-backup').replaceChildren(form, mvNote('On the other device, choose “Load a backup”. The files you downloaded aren’t in it, and neither are the devices you connected.'));
}

async function saveBackup({ id, size, about }) {
  const where = 'api/backup/' + encodeURIComponent(id);
  let path = '';
  // The apps show the page of the godl in them, which saves it itself.
  if (inApp()) path = (await api('POST', where, {})).path;
  else {
    const a = el('a', { href: where, download: about.name });
    document.body.append(a);
    a.click();
    a.remove();
  }
  const done = [moveCard('', el('div', { class: 'mv-done' }, el('span', { class: 'mv-ok', 'aria-hidden': 'true' }, icon('check')),
    el('h2', { tabindex: '-1', text: path ? 'Saved' : 'Here’s your backup' }),
    el('p', { text: joined([path ? path.split('/').pop() : about.name, bytes(size)]) + (path ? '. It’s with your downloads' + (onIphone() ? ', in the Files app.' : '.') : '') })))];
  if (about.again.length) done.push(moveCard('To type in again', el('p', { class: 'hint', text: 'These aren’t in it.' }), mvList(about.again)));
  if (path) done.push(button('Send it somewhere', 'send', () => shareFiles([path]), 'cta'));
  done.push(mvNote(mvSecrets ? 'Keep it and its password apart. With both, anyone has your passwords.' : 'It shows what you downloaded and follow, so keep it to yourself.'));
  $('settings-backup').replaceChildren(...done);
  $('settings-backup').querySelector('h2').focus();
}

// ---------- loading one ----------

let mvOpened = null;       // {id, about, name}

addPage('settings', 'load', {
  title: 'Load a backup',
  open() { mvOpened = null; drawLoad(); },
  close: () => { mvOpened = null; $('settings-load').replaceChildren(); },
});

function drawLoad(said) {
  const at = $('settings-load');
  if (!mvOpened) {
    const input = el('input', { type: 'file', class: 'mv-file', 'aria-label': 'Backup file', onchange: () => input.files[0] && openBackup(input.files[0], msg) });
    const msg = el('p', { class: 'msg', role: 'status' });
    say(msg, said, 'err');
    at.replaceChildren(moveCard('', el('div', { class: 'mv-done' }, el('h2', { text: 'Choose the file' }),
      el('p', { text: 'It’s called something like godl-backup-2026-01-31.godl. Nothing changes before you’ve seen what’s in it.' }),
      el('label', { class: 'cta mv-pick' }, icon('file'), 'Choose a file', input), msg)));
    return;
  }
  at.replaceChildren(...(mvOpened.about.locked ? [lockedBackup()] : whatsInIt()));
}

async function openBackup(file, msg) {
  if (file.size > 32 * 1048576) { say(msg, 'This file is too large to be a backup of godl.', 'err'); return; }
  say(msg, 'Opening it…');
  try {
    mvOpened = Object.assign(await api('POST', 'api/backup/open', file, true), { name: file.name });
    if (here.name === 'load') drawLoad();
  } catch (err) { drawLoad(sentence(err)); }
}

function lockedBackup() {
  const password = mvPassword('Password', true), msg = el('p', { class: 'msg', role: 'status' }), go = el('button', { type: 'submit', class: 'cta' }, 'Unlock');
  setTimeout(() => password.input.focus());
  return el('form', { onsubmit: async (e) => {
    e.preventDefault();
    if (!password.input.value) return;
    go.disabled = true;
    say(msg, 'Unlocking it…');
    try {
      Object.assign(mvOpened, await api('POST', 'api/backup/' + encodeURIComponent(mvOpened.id) + '/unlock', { password: password.input.value }));
      drawLoad();
    } catch (err) {
      if (err.status === 404) { mvOpened = null; drawLoad(sentence(err)); return; }
      say(msg, sentence(err), 'err');
      password.input.select();
    }
    go.disabled = false;
  } }, moveCard('This backup is locked', el('p', { class: 'hint', text: mvOpened.name }), el('div', { class: 'fields' }, password.box, msg, go)));
}

const MV_SYSTEMS = { windows: 'Windows', macos: 'a Mac', linux: 'Linux', android: 'an Android phone', ios: 'an iPhone' };

function whatsInIt() {
  const { about } = mvOpened, take = new Set(about.parts.filter((p) => p.id !== 'settings' || about.untouched).map((p) => p.id));
  // Of a godl that's new here there's nothing to lose.
  let secrets = about.untouched && about.secrets.length > 0;
  const msg = el('p', { class: 'msg', role: 'status' }), go = el('button', { type: 'button', class: 'cta' }, 'Load it');
  const some = (p) => p.names.join(', ') + (p.count > p.names.length ? ' and ' + (p.count - p.names.length) + ' more' : '');
  const rows = about.parts.map((p) => mvChoice(p.id === 'settings' ? p.title : p.title + ' (' + p.count + ')',
    p.id === 'settings' ? 'They take the place of the settings here' : p.count ? some(p) : 'None', take.has(p.id), (on) => { if (on) take.add(p.id); else take.delete(p.id); }));
  const parts = [moveCard('In this backup', el('p', { class: 'hint', text: joined([about.made ? mvDay(about.made) : '', MV_SYSTEMS[about.system] ? 'from ' + MV_SYSTEMS[about.system] : '', 'godl ' + about.version]) }), ...rows)];
  if (about.secrets.length) {
    const box = el('input', { type: 'checkbox', onchange: () => (secrets = box.checked) });
    box.checked = secrets;
    parts.push(moveCard('', el('label', { class: 'line' }, el('b', {}, 'Use the sign-ins in it', el('small', { text: 'They take the place of those here. Only if this backup is your own' })), box, el('i', { class: 'sw' })), mvList(about.secrets)));
  }
  if (about.again.length) parts.push(moveCard('To type in again', el('p', { class: 'hint', text: 'These were left out of it.' }), mvList(about.again)));
  go.addEventListener('click', async () => {
    if (!take.size) { say(msg, 'Tick at least one.', 'err'); return; }
    go.disabled = true;
    say(msg, 'Loading it…');
    try { mvLoaded(await api('POST', 'api/backup/load', { id: mvOpened.id, parts: [...take], secrets }), about); } catch (err) { mvOpened = null; drawLoad(sentence(err)); }
  });
  parts.push(msg, go, mvNote('Everything else is added to what’s here. Unfinished downloads come in paused.'));
  return parts;
}

const mvDay = (at) => new Date(at * 1000).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric' });

function mvLoaded({ parts, notes }, about) {
  const line = (p) => el('div', { class: 'line' }, el('b', {}, p.title, el('small', { text: p.id === 'settings' ? 'Taken from the backup' : p.count === 0 ? 'None in it'
    : p.added === p.count ? p.added + ' added' : p.added + ' added, ' + (p.count - p.added) + ' were here already or can’t be used' })));
  const all = [moveCard('It’s loaded', ...parts.map(line))];
  if (notes.length) all.push(moveCard('Good to know', mvList(notes)));
  if (about.again.length) all.push(moveCard('To type in again', mvList(about.again)));
  // Nearly everything on the page may have changed, its sign-in too.
  all.push(button('Done', '', () => { history.replaceState(null, '', '#downloads'); location.reload(); }, 'cta'));
  $('settings-load').replaceChildren(...all);
  const title = $('settings-load').querySelector('h2');
  title.tabIndex = -1;
  title.focus();
}

// ---------- away from home ----------

// Where Tailscale itself says to get it.
const TAILSCALE = 'https://tailscale.com/download';
const MV_FOR = { windows: '/windows', macos: '/mac', linux: '/linux' };
const awayLast = { last: {} };
let mvFar = null, mvTimer = null, mvPhone = false;

addPage('settings', 'away', {
  title: 'Away from home',
  open() {
    awayLast.last = {};
    try { mvPhone = localStorage.getItem('godl-away-phone') === '1'; } catch { /* it's asked again */ }
    if (inApp()) { drawAwayPhone(); return; }
    mvFar = null;
    lookAway();
  },
  close() { clearTimeout(mvTimer); $('settings-away').replaceChildren(); },
});
document.addEventListener('visibilitychange', () => { if (!document.hidden && here.view === 'settings' && here.name === 'away' && !inApp()) lookAway(); });

// Again and again while it's looked at, so that a step ticks itself.
async function lookAway() {
  clearTimeout(mvTimer);
  try { mvFar = await api('GET', 'api/away'); } catch (err) { if (!mvFar) $('settings-away').replaceChildren(moveCard('', el('p', { class: 'hint', text: sentence(err) }))); }
  if (here.view !== 'settings' || here.name !== 'away') return;
  if (mvFar) set(awayLast, 'all', JSON.stringify([mvFar, mvPhone]), drawAway);
  if (!document.hidden) mvTimer = setTimeout(lookAway, 5000);
}

const mvOutside = (href, text) => el('a', { class: 'chip', href, target: '_blank', rel: 'noopener noreferrer' }, text);
const mvWhat = () => [
  mvNote('Tailscale is a separate app from another company, not part of godl. It has a free plan for personal use, and you need an account there. It connects your own devices to each other wherever they are.'),
  mvNote('Your router needs no open port, and Tailscale encrypts all that goes between your devices. From outside your home, only devices in your own Tailscale network can reach godl.'),
];

function mvStep(n, done, title, text, ...more) {
  return el('li', { class: 'mv-step' + (done ? ' on' : '') }, el('span', { class: done ? 'tick' : 'tick mv-n', 'aria-hidden': 'true' }, done ? icon('check') : String(n)),
    el('div', {}, el('h3', { 'aria-label': done ? title + ', done' : null, text: title }), el('p', { text }), ...more));
}

function drawAway() {
  const { state: at, open, link, ip, name, phones, system, username, https } = mvFar, on = at === 'on', seen = phones.length > 0, phone = seen || mvPhone;
  const onThis = { missing: 'Get it, open it and sign in. This page notices by itself.', off: 'It’s here, but switched off. Open Tailscale and connect.',
    sign_in: 'It’s here. Open Tailscale and sign in.', on: 'It runs here' + (name || ip ? ', as ' + (name || ip) : '') + '.' }[at];
  const said = el('input', { type: 'checkbox', onchange: () => {
    mvPhone = said.checked;
    try { localStorage.setItem('godl-away-phone', mvPhone ? '1' : ''); } catch { /* until it's closed, then */ }
    lookAway();
  } });
  said.checked = mvPhone;
  const steps = [
    mvStep(1, on, 'Tailscale on godl’s computer', onThis, at !== 'missing' ? null : el('div', { class: 'mv-acts' }, mvOutside(TAILSCALE + (MV_FOR[system] || ''), 'Get Tailscale'))),
    mvStep(2, phone, 'Tailscale on your phone', seen ? 'Found ' + phones.join(', ') + '.' : 'With the same account, and connected.',
      seen ? null : el('div', { class: 'mv-acts' }, mvOutside(TAILSCALE + '/android', 'For Android'), mvOutside(TAILSCALE + '/ios', 'For iPhone')),
      seen ? null : el('label', { class: 'line mv-said' }, el('b', { text: 'I’ve done this' }), said, tick())),
    mvStep(3, on && open, 'Open godl to your devices', open ? 'It’s on. They sign in as ' + username + ', with the password you chose.' : 'With a username and password of your own.',
      open ? null : el('div', { class: 'mv-acts' }, button('Turn it on', '', openToMine))),
  ];
  const parts = [moveCard('', el('ol', { class: 'mv-steps' }, ...steps))];
  if (link) {
    const img = el('img', { src: 'api/away/qr?' + encodeURIComponent(link), alt: 'A code with the address ' + link });
    parts.push(moveCard('Scan this with your phone', el('div', { class: 'code' }, el('div', {}, img)),
      el('div', { class: 'line mv-link' }, el('b', { class: 'any', text: link }), button('Copy', 'copy', async () => { if (await copyText(link)) toast('Link copied'); })),
      el('p', { class: 'hint', text: 'It opens at home and away, as long as Tailscale is on there and this computer is awake.' + (https ? ' The browser warns of godl’s own certificate once.' : ' The browser may call it “not secure”, as it can’t see that Tailscale encrypts it.') })));
  }
  parts.push(...mvWhat());
  if (open || link) parts.push(mvNote('Devices on your Wi-Fi at home can open godl too, with that username and password.'));
  $('settings-away').replaceChildren(...parts);
}

// The same as in the settings, asked here so that nobody loses their way.
async function openToMine() {
  const s = state.info.settings, user = el('input', { type: 'text', spellcheck: 'false', autocapitalize: 'off', autocomplete: 'username' });
  user.value = s.webui_username || 'godl';
  const pass = mvPassword('Password');
  if (s.webui_password_set) pass.input.placeholder = 'Empty keeps the one you have';
  const yes = await ask('Open godl to your other devices?', 'Those on your Wi-Fi and in your Tailscale network can then open this page, with this username and password. You sign in here with them too.', [['Turn it on', true, 'cta']],
    [el('div', { class: 'fields' }, el('label', { class: 'well field' }, el('span', { class: 'lab', text: 'Username' }), user), pass.box)]);
  if (!yes) return;
  const username = user.value.trim(), password = pass.input.value;
  if (!username || !(password || s.webui_password_set)) { toast('Choose a username and a password first.', true); return; }
  clearTimeout(mvTimer);
  moveTo({ webui_network: true, webui_username: username, webui_password: password });
}

// On a phone that has a godl of its own, this is about the computer's.
function drawAwayPhone() {
  $('settings-away').replaceChildren(moveCard('', el('ol', { class: 'mv-steps' },
    mvStep(1, false, 'On your computer', 'Open godl there, then Settings and “Use it away from home”. It leads you through it.'),
    mvStep(2, false, 'On this ' + thisThing(), 'Install Tailscale and sign in with the same account.', el('div', { class: 'mv-acts' }, mvOutside(TAILSCALE + (onIphone() ? '/ios' : '/android'), 'Get Tailscale'))),
    mvStep(3, false, 'Scan the code', 'Your computer shows it at the end. Point this ' + thisThing() + '’s camera at it, and the godl on your computer opens in the browser.'))), ...mvWhat());
}
