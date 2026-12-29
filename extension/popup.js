'use strict';

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === 'text') e.textContent = v;
    else if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else e.setAttribute(k, v);
  }
  e.append(...kids.filter(Boolean));
  return e;
};
const icon = (name) => {
  const from = $('i-' + name).cloneNode(true), svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('viewBox', from.getAttribute('viewBox'));
  svg.setAttribute('class', 'i');
  svg.setAttribute('aria-hidden', 'true');
  svg.append(...from.childNodes);
  return svg;
};
const show = (...all) => $('main').replaceChildren(...all.filter(Boolean));
const joined = (...parts) => parts.filter(Boolean).join(' · ');
const bytes = (n) => {
  let u = 'B';
  for (const next of ['KiB', 'MiB', 'GiB', 'TiB']) if (n >= 1024) { n /= 1024; u = next; }
  return (u === 'B' || n >= 99.95 ? Math.round(n) : n.toFixed(1)) + ' ' + u;
};
const lasts = (s) => (s < 60 ? Math.round(s) + ' s' : s < 6000 ? Math.round(s / 60) + ' min' : Math.floor(s / 3600) + ' h ' + Math.round((s % 3600) / 60) + ' min');
const note = (text, bad) => el('p', { class: bad ? 'note err' : 'note', role: bad ? 'alert' : 'note', text });

// ---------- connecting, in a window of its own ----------

const browserName = () => {
  const has = (s) => navigator.userAgent.includes(s);
  return has('Firefox') ? 'Firefox' : has('Edg/') ? 'Edge' : has('OPR/') ? 'Opera' : 'Chrome';
};

function offer(wrong) {
  $('says').textContent = '';
  const go = async () => {
    // Firefox has one say so before an extension may reach even this computer.
    const may = await chrome.permissions.request({ origins: ['http://127.0.0.1/*'] }).catch(() => true);
    if (!may) return;
    if (document.documentElement.classList.contains('alone')) { connect(); return; }
    await connectWindow();
    window.close();
  };
  show(el('p', { class: 'lead', text: 'Hands videos, files and links to the godl on this computer. Connect the two once.' }),
    wrong && note(wrong, true), el('button', { type: 'button', class: 'cta', onclick: go }, 'Connect'));
}

async function connect() {
  const { port } = await kept();
  let asked, at = port, wrong;
  for (at of [port, port + ASIDE]) {
    try { asked = await ask(at, '', 'connect', { name: browserName() }); break; } catch (e) { wrong = e; if (e.godl) break; }
  }
  if (!asked) {
    if (wrong.godl) { offer(wrong.message[0].toUpperCase() + wrong.message.slice(1) + '.'); return; }
    const input = el('input', { type: 'number', min: '1', max: '65535', value: port, 'aria-label': 'Port' });
    show(el('p', { class: 'lead', text: 'Can’t find godl. Start it, and switch on its web interface. If its address ends in another number than this, type that:' }),
      el('label', { class: 'well port' }, el('span', { text: '127.0.0.1 :' }), input),
      el('button', { type: 'button', class: 'cta', onclick: async () => { await chrome.storage.local.set({ port: +input.value || PORT }); connect(); } }, 'Try again'));
    return;
  }
  show(el('p', { class: 'lead', text: 'Now open godl’s page. It asks whether this browser may add downloads. Say yes if it shows this number:' }),
    el('p', { class: 'number', text: asked.number.slice(0, 3) + ' ' + asked.number.slice(3) }), note('Waiting for your yes…'));
  for (;;) {
    await new Promise((next) => setTimeout(next, 700));
    let said;
    try { said = await ask(at, '', 'connected', { ask: asked.ask }); } catch { continue; }
    if (said.answer === 'no') { offer('godl said no, or nobody answered.'); return; }
    if (said.answer !== 'yes') continue;
    await chrome.storage.local.set({ port: port, token: said.token });
    $('says').textContent = 'Connected';
    show(el('p', { class: 'lead', text: 'That’s it. On any page, click the godl button, or right-click a link and choose “Download with godl”.' }),
      el('button', { type: 'button', class: 'cta', onclick: () => window.close() }, 'Done'));
    return;
  }
}

// ---------- the popup ----------

async function look() {
  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  // Not allowed on the browser's own pages, nor in its shop.
  const got = tab && (await chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ['page.js'] }).catch(() => null));
  if (got && got[0] && got[0].result) return got[0].result;
  return { url: '', title: (tab && tab.title) || 'This page', files: [] };
}

async function start() {
  if (location.hash === '#connect') {
    document.documentElement.classList.add('alone');
    connect();
    return;
  }
  const { token, to } = await chrome.storage.local.get({ token: '', to: '' });
  if (!token) { offer(); return; }
  const found = await look();
  let state;
  try {
    state = await godl('state', { url: found.url });
  } catch (e) {
    if (e.status === 401) { await chrome.storage.local.set({ token: '' }); offer('godl doesn’t know this browser any more.'); return; }
    show(note(e.message, true), el('button', { type: 'button', class: 'cta', onclick: start }, 'Try again'));
    return;
  }
  $('says').textContent = 'Connected';
  draw(found, state, to);
}

function draw(page, state, last) {
  const { devices } = state, video = page.video || state.video;
  const chosen = el('em'), pick = el('select', { 'aria-label': 'Send to' }, el('option', { value: '', text: 'This computer' }),
    ...devices.map((d) => el('option', { value: d.id, text: d.name + (d.near ? '' : ' (away)') })));
  pick.value = last;
  if (pick.selectedIndex < 0) pick.value = '';
  const named = () => (chosen.textContent = pick.selectedOptions[0].textContent);
  pick.addEventListener('change', () => { named(); chrome.storage.local.set({ to: pick.value }); });
  named();

  const wrong = note('', true);
  wrong.hidden = true;
  const get = async (by, link, done) => {
    by.disabled = true;
    wrong.hidden = true;
    try {
      await godl('add', { link, to: pick.value });
      done();
    } catch (e) {
      by.disabled = false;
      wrong.textContent = e.message;
      wrong.hidden = false;
    }
  };

  let main = null;
  if (video || page.kind) {
    main = el('button', { type: 'button', class: 'cta' }, icon('download'), 'Download');
    main.addEventListener('click', () => get(main, { url: page.url, title: page.kind ? '' : page.title, video: !page.kind }, () => { main.classList.add('done'); main.replaceChildren(icon('check'), 'On its way'); }));
  }
  const facts = video ? joined(page.seconds > 0 && lasts(page.seconds), page.height > 0 && page.height + 'p') || 'Video' : page.kind ? 'File' : page.url ? 'No video here' : 'The browser keeps this page to itself';
  const img = video && page.image && el('img', { src: page.image, alt: '', referrerpolicy: 'no-referrer' });
  if (img) img.addEventListener('error', () => img.remove());
  const files = page.files.map((f) => {
    const b = el('button', { type: 'button', class: 'rb', 'aria-label': 'Download ' + f.name, title: 'Download' }, icon('download'));
    b.addEventListener('click', () => get(b, { url: f.url, title: '', video: false }, () => { b.classList.add('done'); b.replaceChildren(icon('check')); b.setAttribute('aria-label', 'On its way'); }));
    return el('li', {}, el('span', { class: 't', 'data-k': f.kind, 'aria-hidden': 'true' }, icon(f.kind)), el('div', { class: 'x' }, el('b', { text: f.name, title: f.name }), el('span', { text: f.size > 0 ? bytes(f.size) : f.url.startsWith('magnet:') ? 'Torrent' : new URL(f.url).hostname })), b);
  });
  show(el('div', { class: 'well what' }, img, el('div', {}, el('b', { text: page.title }), el('span', { text: facts }))),
    (main || files.length) && devices.length && el('div', { class: 'well to' }, el('b', { text: 'Send to' }), chosen, icon('next'), pick),
    main, wrong, files.length && el('h2', { text: main ? 'Also on this page' : 'On this page' }), files.length && el('ul', { class: 'well' }, ...files),
    note('Or right-click any link and choose “Download with godl”.'));
}

start();
