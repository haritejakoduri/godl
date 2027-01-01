// One’s other devices, and the browser button. What's in app.js is known here.
'use strict';

const mine = { known: false, on: false, name: '', port: 0, list: [], found: [], pairing: null, moves: [], buttons: [], ask: null };
const mineLast = { last: {} };
let mineTo = null, mineAsked = '';

const DEVICE_ICON = { phone: 'phone', tablet: 'tablet', computer: 'laptop', server: 'server', tv: 'tv' };
const deviceIcon = (d) => DEVICE_ICON[d.kind] || 'laptop';
const deviceTile = (d) => el('span', { class: 't dev', 'data-near': String(d.near !== false), 'aria-hidden': 'true' }, icon(deviceIcon(d)));
const spaced = (number) => number.slice(0, 3) + ' ' + number.slice(3);
const deviceOf = (id) => mine.list.find((d) => d.id === id);
const quietly = (promise) => promise.catch(sorry);
const deviceRow = (pic, title, text, ...more) => el('li', { class: 'row' }, pic, el('div', { class: 'x' }, el('b', { text: title }), el('span', { text })), ...more);

onFeed.push(({ devices }) => {
  if (!devices) return;
  const was = mine.pairing;
  Object.assign(mine, devices, { known: true });
  if (here.view === 'devices') drawMine();
  if (here.view === 'downloads' && D.id) renderDetail();
  if (mine.pairing && mine.pairing.stage === 'done' && !(was && was.stage === 'done')) pairedNow();
  askMine();
});

function drawMine() {
  if (!here.name) drawDevices();
  if (here.name === 'add') drawAdd();
  if (here.name === 'to') drawTo();
  if (here.name === 'button') drawButton();
}

// ---------- the list ----------

addPage('devices', '', {
  tools: () => [round('Add a device or server', 'plus', (e) => openMenu(e.currentTarget, [
    { text: 'Add a device', icon: 'devices', do: () => go('#devices/add') },
    { text: 'Add a server', icon: 'server', do: () => { go('#remote'); setTimeout(addServer); } },
  ]), 'gl')],
  open: () => drawMine(),
});

function drawDevices() {
  const { on, name, list, moves, buttons } = mine;
  const coming = moves.filter((m) => !m.out && m.state !== 'done');
  set(mineLast, 'list', JSON.stringify([on, name, list, coming.map((m) => [m.id, m.state, m.why])]), () => {
    const rows = list.map((d) => el('li', { class: 'row' }, deviceTile(d),
      el('a', { class: 'x', href: address('devices', 'to', d.id) }, el('b', { text: d.name }), el('span', { text: d.near ? 'Nearby' : 'Away · gets files when it’s back' })),
      el('span', { class: 'chip on-to', 'aria-hidden': 'true' }, 'Send')));
    if (!rows.length) {
      rows.push(el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'file', 'aria-hidden': 'true' }, icon('plus')),
        el('a', { class: 'x', href: '#devices/add' }, el('b', { text: 'Add a device' }), el('span', { text: 'Send files and links to your other phones and computers that have godl' }))));
    }
    const box = el('input', { type: 'checkbox', onchange: () => quietly(api('PUT', 'api/devices', { on: box.checked })) });
    box.checked = on;
    const called = el('button', { type: 'button', class: 'line', onclick: renameMine }, el('b', { text: 'This device is called' }), el('em', { text: name }), icon('next'));
    const parts = [el('section', { class: 'gl card', 'aria-labelledby': 'h-mine' }, el('h2', { id: 'h-mine', text: 'My devices' }), el('ul', { class: 'rows' }, ...rows))];
    if (coming.length) {
      mineLast.coming = new Map();
      parts.push(el('section', { class: 'gl card', 'aria-labelledby': 'h-coming' }, el('h2', { id: 'h-coming', text: 'On its way here' }), el('ul', { class: 'rows' }, ...coming.map((m) => {
        const row = deviceRow(tile(moveKind(m)), m.name, '', round(m.state === 'failed' ? 'Take off the list' : 'Stop', 'close', () => quietly(api('DELETE', 'api/moves/' + m.id))));
        mineLast.coming.set(m.id, row.querySelector('.x span'));
        return row;
      }))));
    }
    // To be found before there's anyone it knows is of use only on the page for that.
    if (on || list.length) {
      parts.push(el('section', { class: 'gl card lines' }, el('label', { class: 'line' }, el('b', {}, 'Send and get files', el('small', { text: 'Only with the devices you connected, on your own network.' + (onIphone() ? ' godl has to be open here.' : '') })), box, el('i', { class: 'sw' })), called));
    }
    $('devices-mine').replaceChildren(...parts);
  });
  for (const m of coming) {
    const line = mineLast.coming.get(m.id), from = deviceOf(m.device);
    line.textContent = joined([from && 'From ' + from.name, moveLine(m)]);
  }
  // It's for a browser on the same computer.
  if (!inApp()) {
    set(mineLast, 'buttons', JSON.stringify(buttons), () => {
      const rows = buttons.map((b) => deviceRow(el('span', { class: 't dev', 'aria-hidden': 'true' }, icon('app')), b.name, 'Can add downloads',
        round('Disconnect ' + b.name, 'close', async () => {
          if (await ask('Disconnect ' + b.name + '?', 'Its godl button can’t add downloads any more.', [['Disconnect', true, 'cta']])) quietly(api('DELETE', 'api/button/' + b.id));
        })));
      rows.push(el('li', { class: 'row' }, el('span', { class: 't', 'data-k': 'app', 'aria-hidden': 'true' }, icon('download')),
        el('a', { class: 'x', href: '#devices/button' }, el('b', { text: 'Browser button' }), el('span', { text: 'Download from any page in Chrome, Edge or Firefox' })),
        el('span', { class: 'rb on-to', 'aria-hidden': 'true' }, icon('next'))));
      $('devices-more').replaceChildren(el('section', { class: 'gl card', 'aria-labelledby': 'h-button' }, el('h2', { id: 'h-button', text: 'In your browser' }), el('ul', { class: 'rows' }, ...rows)));
    });
  }
}

async function renameMine() {
  const input = el('input', { type: 'text', maxlength: '40', value: mine.name, 'aria-label': 'Name', autocapitalize: 'words' });
  if (await ask('What is this device called?', 'Your other devices show it by this name.', [['Save', true, 'cta']], [el('div', { class: 'well field' }, input)])) {
    if (input.value.trim()) quietly(api('PUT', 'api/devices', { name: input.value.trim() }));
  }
}

// ---------- connecting ----------

const PAIR_NOTE = 'You do this once for each device. Files go straight between them, encrypted, and never through the internet.';

addPage('devices', 'add', {
  title: 'Add a device',
  open() {
    if (mine.on) quietly(api('POST', 'api/devices/look'));
    mineLast.last.add = '';
    drawAdd();
  },
  // What's not been compared by then isn't going to be.
  close() { if (mine.pairing && mine.pairing.stage !== 'done') endPairing(); },
});

const endPairing = () => api('POST', 'api/devices/same', { yes: false }).catch(() => {});

function pairedNow() {
  const { name } = mine.pairing;
  toast('Connected to ' + name);
  endPairing();
  if (here.view === 'devices' && here.name === 'add') goUp('#devices');
}

function drawAdd() {
  const { on, name, found, pairing: p } = mine;
  set(mineLast, 'add', JSON.stringify([on, name, found, p]), () => {
    const field = $('devices-add').querySelector('.address input'), typed = field && field.value;
    $('devices-add').replaceChildren(...(p && p.stage !== 'done' ? pairCard(p) : on ? lookCard(found, name, typed) : [
      el('section', { class: 'gl card none' }, el('h2', { text: 'Send files to your other devices' }),
        el('p', { text: 'To your phones and computers that have godl, on the same Wi-Fi or network. ' + (onIphone() ? 'You type in the address of one of them.' : 'They then find this one, as “' + name + '”.') }),
        button(onIphone() ? 'Connect a device' : 'Look for my devices', onIphone() ? 'devices' : 'search', () => quietly(api('PUT', 'api/devices', { on: true })), 'cta')),
      el('p', { class: 'by-the-way', text: PAIR_NOTE })]));
  });
}

function lookCard(found, name, typed) {
  const to = el('input', { type: 'text', placeholder: '192.168.1.20', spellcheck: 'false', autocapitalize: 'off', autocomplete: 'off', inputmode: 'url', 'aria-label': 'Address', required: true });
  to.value = typed || '';
  const connect = (body) => quietly(api('POST', 'api/devices/pair', body));
  const rows = found.map((d) => el('li', { class: 'row' }, deviceTile(d),
    el('button', { type: 'button', class: 'x', onclick: () => connect({ id: d.id }) }, el('b', { text: d.name }), el('span', { text: joined([d.os, 'Nearby']) })), el('span', { class: 'chip on-to', 'aria-hidden': 'true' }, 'Connect')));
  if (onIphone()) return iphoneCard(rows, to, connect);
  rows.push(el('li', { class: 'row' }, el('span', { class: 't dev looks', 'data-near': 'false', 'aria-hidden': 'true' }, icon('wifi')),
    el('div', { class: 'x' }, el('b', { text: found.length ? 'Looking for more…' : 'Looking…' }), el('span', { class: 'whole', text: 'Open godl there, then Devices and “Add a device”. Here, this one is called ' + name + '.' }))));
  return [
    el('section', { class: 'gl card', 'aria-labelledby': 'h-near' }, el('h2', { id: 'h-near', text: 'Nearby' }), el('ul', { class: 'rows' }, ...rows)),
    el('form', { class: 'gl card by-address', onsubmit: (e) => { e.preventDefault(); connect({ address: to.value.trim() }); } },
      el('h2', { text: 'Not found? Type its address' }), el('div', { class: 'well address' }, to, el('button', { type: 'submit', class: 'chip' }, 'Connect')),
      el('p', { class: 'by-the-way', text: 'This one answers at port ' + mine.port + '.' })),
    el('p', { class: 'by-the-way', text: PAIR_NOTE }),
  ];
}

// iOS keeps to itself what's said to everyone on a network, which is how
// the others find each other.
function iphoneCard(rows, to, connect) {
  const lan = state.info.lan && state.info.lan[0], own = lan && (lan.includes(':') ? '[' + lan + ']' : lan) + ':' + mine.port;
  return [
    rows.length ? el('section', { class: 'gl card', 'aria-labelledby': 'h-near' }, el('h2', { id: 'h-near', text: 'Nearby' }), el('ul', { class: 'rows' }, ...rows)) : null,
    el('form', { class: 'gl card by-address', onsubmit: (e) => { e.preventDefault(); connect({ address: to.value.trim() }); } },
      el('h2', { text: 'Type the other one’s address' }), el('div', { class: 'well address' }, to, el('button', { type: 'submit', class: 'chip' }, 'Connect'))),
    el('p', { class: 'by-the-way', text: 'The iPhone app can’t look for others by itself. Open godl on the other one, then Devices and “Add a device”. Its address is in its network settings.' + (own ? ' Or type this one’s there: ' + own : '') }),
    el('p', { class: 'by-the-way', text: PAIR_NOTE }),
  ].filter(Boolean);
}

function pairCard(p) {
  const who = el('div', { class: 'well who' }, deviceTile(p), el('div', { class: 'x' }, el('b', { text: p.name }), el('span', { text: joined([p.os, p.stage === 'calling' ? 'Asking it…' : 'Nearby']) })));
  const card = (title, ...more) => el('section', { class: 'gl pairing' }, el('h2', { text: title }), ...more);
  const no = (text) => button(text, '', endPairing, 'quiet');
  if (p.stage === 'failed') return [card('That didn’t work', el('p', { text: p.why }), who, button('Try again', '', endPairing, 'cta'))];
  if (p.stage === 'calling') return [card('Connecting…', who, no('Cancel'))];
  const number = el('p', { class: 'n number', text: spaced(p.number) });
  if (p.stage === 'waiting') return [card('Now say yes on the other one', number, who, no('Cancel')), el('p', { class: 'by-the-way', text: PAIR_NOTE })];
  const refuse = no('No, that isn’t mine');
  refuse.classList.add('bad');
  return [card('Do both show the same number?', number, who, button('Yes, connect', '', () => quietly(api('POST', 'api/devices/same', { yes: true })), 'cta'), refuse), el('p', { class: 'by-the-way', text: PAIR_NOTE })];
}

// Another device or a browser asks to be connected, wherever one is on the
// page.
async function askMine() {
  const p = mine.pairing, onIt = here.view === 'devices' && here.name === 'add';
  const now = p && p.stage === 'compare' && !onIt ? 'd' + p.number : mine.ask ? 'b' + mine.ask.number : '';
  if (mineAsked && mineAsked !== now && mineAsked !== 'said') {
    mineAsked = 'said';
    ask.close();
    return;
  }
  if (!now || mineAsked || asking() || layers.length) return;
  mineAsked = now;
  const device = now[0] === 'd', who = device ? p : mine.ask;
  const over = ask(device ? '“' + who.name + '” wants to connect' : who.name + ' wants to add downloads',
    device ? 'Say yes only if it’s yours and both show this number. It can then send files here.' : 'Say yes only if its godl button shows this number.',
    [['Yes, connect', 'yes', 'cta'], ['No, that isn’t mine', 'no', 'chip bad']], [el('p', { class: 'n number', text: spaced(who.number) })]);
  // Leaving it is a no as well.
  $('ask-acts').lastChild.remove();
  // Or Enter, pressed for something else, would say yes.
  $('ask-title').tabIndex = -1;
  $('ask-title').focus();
  const yes = (await over) === 'yes', late = mineAsked === 'said';
  mineAsked = 'said';
  if (!late) await quietly(api('POST', device ? 'api/devices/same' : 'api/button/same', { yes }));
  mineAsked = '';
}

// ---------- sending ----------

const moveKind = (m) => (m.link ? 'file' : m.folder ? 'folder' : typeOf(m.name) || 'file');
function moveLine(m) {
  const size = m.link ? 'Link' : m.folder ? joined([count(m.count, 'file'), bytes(m.total)]) : bytes(m.total);
  switch (m.state) {
    case 'waiting': return joined([size, 'Waiting']);
    case 'active': return m.link || !m.total ? size : joined([percent(m.done, m.total) + ' of ' + bytes(m.total), m.speed > 0 && left((m.total - m.done) / m.speed)]);
    case 'failed': return m.why || 'It didn’t arrive';
    case 'stopped': return joined([size, 'Stopped']);
    default: return size;
  }
}

const filesFor = el('input', { type: 'file', multiple: true, hidden: true });
page.append(filesFor);
filesFor.addEventListener('change', () => {
  const to = mineTo, all = [...filesFor.files];
  filesFor.value = '';
  sendFiles(to, all);
});
const goingUp = new Map();   // name -> how much of it godl has, while it's copied there
async function sendFiles(to, all) {
  for (const f of all) goingUp.set(f.name, 0);
  drawMine();
  for (const f of all) {
    await quietly(new Promise((done, fail) => {
      // fetch doesn't say how far it is.
      const x = new XMLHttpRequest();
      x.open('POST', 'api/devices/' + to + '/upload?name=' + encodeURIComponent(f.name));
      x.upload.onprogress = (e) => { goingUp.set(f.name, e.loaded / (e.total || 1)); drawMine(); };
      x.onerror = () => fail(new Error('Can’t reach godl. Is it still running?'));
      x.onload = () => { if (x.status === 200) { done(); return; } let why; try { why = JSON.parse(x.responseText).error; } catch { /* none given */ } fail(new Error(why || 'That didn’t work.')); };
      x.send(f);
    }));
    goingUp.delete(f.name);
    drawMine();
  }
}

const sendTo = (id, what) => api('POST', 'api/devices/' + id + '/send', what);
const sendable = (j) => isHere(j) || /^(https?|magnet):/i.test(j.source);

function chooseToSend(by, to) {
  const jobs = [...state.jobs.values()].filter(sendable).sort((a, b) => (b.ended || b.created) - (a.ended || a.created)).slice(0, 50);
  openMenu(by, [
    { text: inApp() ? 'Photos and files' : 'Files', icon: 'file', now: true, do: () => { mineTo = to; filesFor.click(); } },
    ...(jobs.length ? [{ text: 'One of my downloads', icon: 'download', more: () => jobs.map((j) => ({ text: jobName(j), icon: KIND_ICON[jobKind(j)], do: () => quietly(sendTo(to, { jobs: [j.id] })) })) }] : []),
    { text: 'A link', icon: 'link', do: () => sendLink(to) },
  ]);
}
async function sendLink(to) {
  const input = el('input', { type: 'text', inputmode: 'url', placeholder: 'https://', 'aria-label': 'Link', autocapitalize: 'off', spellcheck: 'false' });
  const over = ask('Send a link', deviceOf(to).name + ' downloads it.', [['Send', true, 'cta']], [el('div', { class: 'well field' }, input)]);
  input.focus();
  if (await over && input.value.trim()) quietly(sendTo(to, { links: [{ url: input.value.trim() }] }));
}

// From an opened download.
function sendJob(j) {
  const send = async (d) => {
    await sendTo(d.id, { jobs: [j.id] });
    toast(d.near ? 'On its way to ' + d.name : d.name + ' gets it when it’s back');
  };
  if (mine.list.length === 1) { quietly(send(mine.list[0])); return; }
  openMenu($('d-acts').querySelector('.to-device'), mine.list.map((d) => ({ text: d.name, icon: deviceIcon(d), note: d.near ? '' : 'Away', do: () => quietly(send(d)) })));
}

addPage('devices', 'to', {
  up: '#devices', bare: '',
  title: ([id]) => { const d = deviceOf(id); return d ? 'To ' + d.name : 'Send'; },
  tools: ([id]) => [round('More', 'more', (e) => openMenu(e.currentTarget, [
    { text: 'Clear what’s done', icon: 'check', do: () => mine.moves.filter((m) => m.device === id && ['done', 'stopped', 'failed'].includes(m.state)).forEach((m) => quietly(api('DELETE', 'api/moves/' + m.id))) },
    { text: 'Disconnect', icon: 'close', bad: true, do: () => partFrom(id) },
  ]), 'gl')],
  open: () => { mineLast.last.to = ''; drawTo(); },
});

async function partFrom(id) {
  const d = deviceOf(id);
  if (!d || !await ask('Disconnect ' + d.name + '?', 'Neither can send to the other any more, until you connect them again.', [['Disconnect', true, 'cta']])) return;
  api('DELETE', 'api/devices/' + id).then(() => goUp('#devices'), sorry);
}

const moveRows = new Map();
const aim = { says: el('p', { class: 'aim-says', role: 'status' }), list: el('ul'), up: el('ul', { class: 'aim-up' }) };
function drawTo() {
  const id = here.at[1], d = deviceOf(id);
  if (!d) {
    if (mine.known) go('#devices', true);
    return;
  }
  const all = mine.moves.filter((m) => m.out && m.device === id);
  if ($('title').textContent !== titleNow()) renderHead();
  set(mineLast, 'to', JSON.stringify([id, d.kind, d.near]), () => {
    moveRows.clear();
    aim.list.replaceChildren();
    $('devices-to').replaceChildren(
      el('div', { class: 'aim', 'aria-hidden': 'true' }, el('i'), el('i'), el('span', { class: 't dev', 'data-near': String(d.near) }, icon(deviceIcon(d)))),
      aim.says, aim.list, aim.up,
      button('Send something', 'plus', (e) => chooseToSend(e.currentTarget, id), 'cta'));
  });
  const done = all.filter((m) => m.state === 'done').length, speed = all.reduce((n, m) => n + (m.state === 'active' ? m.speed : 0), 0);
  const waits = all.some((m) => m.state === 'waiting' || m.state === 'active');
  const says = !d.near && waits ? 'Goes when it’s back' : all.length ? joined([done + ' of ' + all.length + ' sent', speed > 0 && rate(speed)]) : d.near ? 'It’s nearby' : 'It’s away. It gets files when it’s back.';
  if (aim.says.textContent !== says) aim.says.textContent = says;
  const cta = $('devices-to').lastChild, label = all.length ? 'Send something else' : 'Send something';
  if (cta.textContent !== label) cta.lastChild.textContent = label;

  for (const [k, r] of moveRows) if (!all.some((m) => m.id === k)) { r.li.remove(); moveRows.delete(k); }
  for (const m of all) {
    let r = moveRows.get(m.id);
    if (!r) {
      r = { last: {}, says: el('span'), act: el('span', { class: 'does' }), water: water() };
      r.li = el('li', { class: 'gl dl' }, r.water, tile(moveKind(m)), el('div', { class: 'x' }, el('b', { text: m.name }), r.says), r.act);
      moveRows.set(m.id, r);
      aim.list.append(r.li);
    }
    const how = m.state === 'waiting' && m.done ? 'paused' : m.state;
    if (r.li.dataset.s !== how) r.li.dataset.s = how;
    set(r, 'text', moveLine(m), (v) => (r.says.textContent = v));
    set(r, 'part', m.state === 'done' || !m.total ? 0 : m.done / m.total, (v) => fillWater(r.water, v));
    set(r, 'state', m.state, (s) => {
      const drop = () => quietly(api('DELETE', 'api/moves/' + m.id));
      r.act.replaceChildren(...(s === 'done' ? [el('span', { class: 'rb', role: 'img', 'aria-label': 'Sent' }, icon('check'))]
        : s === 'waiting' || s === 'active' ? [round('Stop', 'close', drop)]
          : [round('Send again', 'retry', () => quietly(api('POST', 'api/moves/' + m.id + '/again')))]));
    });
  }
  // What godl still has to be given by this browser.
  const up = [...goingUp];
  set(mineLast, 'up', up.map(([n]) => n).join('\n') + id, () => aim.up.replaceChildren(...up.map(([name]) => el('li', { class: 'gl dl', 'data-s': 'active' }, water(), tile(typeOf(name) || 'file'), el('div', { class: 'x' }, el('b', { text: name }), el('span', { text: 'Getting it ready…' }))))));
  up.forEach(([, part], i) => fillWater(aim.up.children[i].firstChild, part));
}
const water = () => el('span', { class: 'w', 'aria-hidden': 'true' }, ...['back', 'full', 'front'].map((c) => el('i', { class: c })));
const fillWater = (w, part) => { w.style.transform = part ? 'translateX(' + ((part - 1) * 100).toFixed(1) + '%)' : 'translateX(calc(-100% - 20px))'; };

// ---------- the browser button ----------

addPage('devices', 'button', { title: 'Browser button', open: () => drawButton() });

const getButton = (href, name, text) => (first) => el('a', { class: first ? 'cta' : 'chip', href, download: name }, icon('download'), text);
const forChrome = getButton('api/button', 'godl-button.zip', 'For Chrome or Edge'), forFirefox = getButton('api/button/firefox', 'godl-button-firefox.zip', 'For Firefox');
function drawButton() {
  set(mineLast, 'how', location.hostname, () => {
    const steps = (title, ...all) => el('section', { class: 'gl card steps' }, el('h2', { text: title }), el('ol', {}, ...all.map((text) => el('li', { text }))));
    $('devices-button').replaceChildren(
      el('section', { class: 'gl card none' }, el('h2', { text: 'Download from any page' }), el('p', { text: 'A godl button beside the address bar, and “Download with godl” when you right-click a link. It works in a browser on the computer godl runs on.' }),
        ...(/Firefox\//.test(navigator.userAgent) ? [forFirefox(true), forChrome()] : [forChrome(true), forFirefox()])),
      steps('In Chrome or Edge', 'Unpack godl-button.zip, and leave the folder where it can stay.', 'Open chrome://extensions, or edge://extensions in Edge, and turn on “Developer mode”.', 'Choose “Load unpacked” and pick the godl-button folder.', 'Click the godl button, then “Connect”, and say yes here if both show the same number.'),
      steps('In Firefox', 'Open about:debugging, then “This Firefox”.', 'Choose “Load Temporary Add-on” and pick godl-button-firefox.zip, as it is.', 'Click the godl button, then “Connect”, and say yes here if both show the same number.'),
      el('p', { class: 'by-the-way', text: 'Firefox forgets the button when it’s closed: it keeps only add-ons from its own store.' }));
  });
}
