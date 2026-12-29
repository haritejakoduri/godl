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
