// "Download with godl", in the menu of a right-click.
'use strict';
if (typeof importScripts === 'function') importScripts('common.js');

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({ id: 'get', title: 'Download with godl', contexts: ['link', 'video', 'audio', 'image'] });
  });
});

// What became of it shows on the button for a moment.
function mark(text, colour, title) {
  chrome.action.setBadgeBackgroundColor({ color: colour });
  chrome.action.setBadgeText({ text });
  chrome.action.setTitle({ title });
  setTimeout(() => { chrome.action.setBadgeText({ text: '' }); chrome.action.setTitle({ title: 'godl' }); }, 4000);
}

// ---------- what the browser downloads ----------

// Only there once that's been turned on, in the popup. A size may only be
// known a little later than the download itself.
let heard = false;
function hear() {
  if (heard || !chrome.downloads) return;
  heard = true;
  chrome.downloads.onCreated.addListener((item) => { if (sizeIs(item) > 0) consider(item); });
  chrome.downloads.onChanged.addListener(async ({ id, totalBytes, fileSize }) => {
    const size = totalBytes || fileSize;
    if (!size || size.previous > 0 || !(size.current > 0)) return;
    const [item] = await chrome.downloads.search({ id });
    if (item) consider(item);
  });
}
hear();
chrome.permissions.onAdded.addListener(async ({ permissions }) => {
  if (!(permissions || []).includes('downloads')) return;
  // The popup may have closed when the browser asked.
  await chrome.storage.local.set({ take: true });
  hear();
});
chrome.permissions.onRemoved.addListener(({ permissions }) => {
  if ((permissions || []).includes('downloads')) chrome.storage.local.set({ take: false });
});

const asking = new Set();
async function consider(item) {
  const { take, sites } = await chosen(), { token } = await kept();
  const own = item.byExtensionId, away = item.incognito;   // what's private stays so
  if (!take || !token || own || away || item.state !== 'in_progress' || sizeIs(item) < LARGE || !/^https?:/i.test(item.finalUrl || item.url)) return;
  const site = sites[siteOf(item)];
  if (site === 'never' || asking.has(item.id)) return;
  asking.add(item.id);
  if (site !== 'always') { chrome.windows.create({ url: 'popup.html#offer=' + item.id, type: 'popup', width: 400, height: 470 }); return; }
  try {
    await handOver(item.id);
    mark('✓', '#04562a', 'godl has taken it over');
  } catch (e) { mark('!', '#a00d16', e.message + ' The browser goes on with it.'); }
}

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const { token } = await kept();
  if (!token) { connectWindow(); return; }
  // Something played piece by piece has no address but the page's.
  const own = [info.linkUrl, info.srcUrl].find(isLink), url = own || info.pageUrl;
  const video = !own;
  try {
    await godl('add', { link: { url, title: video && tab ? tab.title || '' : '', video }, to: '' });
    mark('✓', '#04562a', 'On its way');
  } catch (e) {
    if (e.status === 401) { await chrome.storage.local.set({ token: '' }); connectWindow(); return; }
    mark('!', '#a00d16', e.message);
  }
});
