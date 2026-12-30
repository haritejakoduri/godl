// Talks to the godl on this computer, and to nothing else.
'use strict';

const PORT = 8787;                       // where its page is, unless moved
const ASIDE = 2;                         // as BUTTON_FROM_PAGE in godl
const kept = () => chrome.storage.local.get({ port: PORT, token: '' });

// Without credentials, or the browser would ask for the page's password.
async function ask(port, token, what, body = {}) {
  const headers = { 'Content-Type': 'application/json' };
  if (token) headers.Authorization = 'Bearer ' + token;
  const answer = await fetch(`http://127.0.0.1:${port}/button/${what}`, { method: 'POST', headers, body: JSON.stringify(body), credentials: 'omit' });
  const said = await answer.json().catch(() => null);
  if (answer.ok && said) return said;
  const wrong = new Error((said && said.error) || 'That isn’t godl.');
  // godl always says what's wrong in words.
  Object.assign(wrong, { status: answer.status, godl: !!said });
  throw wrong;
}

// Two up from its page is where it listens for this once the page is open to
// other devices.
async function godl(what, body) {
  const { port, token } = await kept();
  let wrong;
  for (const p of [port, port + ASIDE]) {
    try {
      return await ask(p, token, what, body);
    } catch (e) {
      if (e.godl) throw e;
      wrong = e;
    }
  }
  throw Object.assign(new Error('Can’t reach godl. Is it running, with its page switched on?'), { away: true, cause: wrong });
}

const isLink = (url) => /^(https?:\/\/|magnet:\?)/i.test(url || '');

// ---------- taking over what the browser downloads ----------

const LARGE = 20e6;                      // anything smaller is here in no time
const chosen = () => chrome.storage.local.get({ take: false, sites: {} });

// What's asked about, and remembered, is the site it was found on.
function siteOf(item) {
  for (const from of [item.referrer, item.finalUrl || item.url]) {
    try { const u = new URL(from); if (/^https?:$/.test(u.protocol)) return u.hostname.replace(/^www\./, ''); } catch { /* then by the other */ }
  }
  return '';
}
const sizeIs = (item) => Math.max(item.totalBytes || 0, item.fileSize || 0);

// The browser goes on with it until godl has said yes.
async function handOver(id) {
  const [item] = await chrome.downloads.search({ id });
  if (!item || item.state !== 'in_progress') throw new Error('The browser has it already.');
  await godl('add', { link: { url: item.finalUrl || item.url, title: '', video: false }, to: '', size: sizeIs(item), referrer: item.referrer || '' });
  await chrome.downloads.cancel(id).catch(() => {});
}

// Stays open while one says yes in godl, which the popup wouldn't.
const connectWindow = () => chrome.windows.create({ url: 'popup.html#connect', type: 'popup', width: 400, height: 560 });
