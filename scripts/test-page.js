// Tries the web page in a real browser: that Back, ✕ and Escape lead
// somewhere sensible from every page, and that the player keeps its speed
// and its order of songs. It starts a godl of its own, with everything in a
// temporary folder, and downloads only from itself.
//
//   cargo build && npm i playwright && npx playwright install chromium
//   node scripts/test-page.js [words of the tests to run]
//
// GODL is the program to try, if not target/debug/godl. With PAGE=src the
// page's own files come from src/webui/static, so there's no need to build
// after every change to them. It needs ffmpeg and zip, to make
// something to play.
'use strict';

const { chromium } = require('playwright'), fs = require('fs'), os = require('os'), path = require('path'), http = require('http');
const { spawn, execFileSync } = require('child_process'), assert = require('assert');

const root = path.join(__dirname, '..'), GODL = process.env.GODL || path.join(root, 'target/debug/godl');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'godl-page-')), at = (...p) => path.join(tmp, ...p);
const env = Object.assign({}, process.env, {
  HOME: tmp, GODL_DATA_DIR: at('data'), GODL_DOWNLOADS_DIR: at('dl'), GODL_SOCKET_PATH: at('s.sock'), GODL_NO_TRAY: '1', NO_PROXY: '127.0.0.1,localhost', no_proxy: '127.0.0.1,localhost',
});
for (const end of ['SIGINT', 'SIGTERM']) process.on(end, () => { for (const c of children) c.kill(); process.exit(1); });
const wait = (ms) => new Promise((done) => setTimeout(done, ms));
const children = [];
const run = (...args) => { const c = spawn(GODL, args, { env, stdio: 'ignore' }); children.push(c); return c; };
const godl = (...args) => execFileSync(GODL, args, { env, encoding: 'utf8' });
const ffmpeg = (...args) => execFileSync('ffmpeg', ['-v', 'error', '-y', ...args]);
async function freePort() {
  const s = http.createServer().listen(0, '127.0.0.1');
  await new Promise((done) => s.once('listening', done));
  const { port } = s.address();
  await new Promise((done) => s.close(done));
  return port;
}

// ---------- something to download ----------

function make() {
  for (const d of ['files', 'dav/Songs', 'dav/Deep/Deeper', 'dl', 'data']) fs.mkdirSync(at(d), { recursive: true });
  const film = (name, ...how) => ffmpeg('-f', 'lavfi', '-i', 'testsrc=s=320x180:r=25', '-f', 'lavfi', '-i', 'sine=440', '-t', '90', '-pix_fmt', 'yuv420p', ...how, at('files', name));
  const h264 = ['-c:v', 'libx264', '-preset', 'ultrafast', '-g', '50'];
  film('A Film (2001).mp4', ...h264, '-c:a', 'aac', '-movflags', '+faststart');
  film('Old Film (1999).avi', '-c:v', 'mpeg4', '-vtag', 'XVID', '-c:a', 'libmp3lame');
  for (const n of [1, 2, 3]) film('The Series S01E0' + n + '.mkv', ...h264, '-c:a', 'ac3');
  for (const n of [1, 2, 3, 4, 5]) {
    const tags = ['-metadata', 'title=Song ' + n, '-metadata', 'album=The Album', '-metadata', 'artist=Someone', '-metadata', 'track=' + n];
    const song = at('dav/Songs', '0' + n + ' Song ' + n + '.mp3');
    ffmpeg('-f', 'lavfi', '-i', 'sine=' + 200 * n, '-t', '30', ...tags, song);
  }
  execFileSync('zip', ['-q', '-0', '-r', at('files', 'Someone - The Album.zip'), '.'], { cwd: at('dav/Songs') });
  fs.writeFileSync(at('dav/Deep/Deeper/note.txt'), 'hello');
  // godl would rather fetch its own.
  fs.mkdirSync(at('data/bin'), { recursive: true });
  for (const n of ['ffmpeg', 'ffprobe']) fs.symlinkSync(execFileSync('sh', ['-c', 'command -v ' + n], { encoding: 'utf8' }).trim(), at('data/bin', n));
}
// Files, and under /slow one that never gets far.
function files() {
  return new Promise((done) => {
    const s = http.createServer((q, r) => {
      if (q.url.startsWith('/slow')) {
        r.writeHead(200, { 'Content-Length': 1e9 });
        const t = setInterval(() => r.write(Buffer.alloc(20000)), 100);
        r.on('close', () => clearInterval(t));
        return;
      }
      const f = at('files', decodeURIComponent(q.url.slice(1)));
      if (!fs.existsSync(f)) { r.writeHead(404).end(); return; }
      const b = fs.readFileSync(f), m = /bytes=(\d+)-(\d*)/.exec(q.headers.range || '');
      const [a, z] = m ? [+m[1], m[2] ? Math.min(+m[2], b.length - 1) : b.length - 1] : [0, b.length - 1];
      r.writeHead(m ? 206 : 200, Object.assign({ 'Accept-Ranges': 'bytes', 'Content-Length': z - a + 1 }, m ? { 'Content-Range': `bytes ${a}-${z}/${b.length}` } : {}));
      r.end(q.method === 'HEAD' ? undefined : b.subarray(a, z + 1));
    }).listen(0, '127.0.0.1', () => done(s));
  });
}

// ---------- the page ----------

const TYPES = { html: 'text/html; charset=utf-8', js: 'text/javascript; charset=utf-8', css: 'text/css; charset=utf-8' };
let browser, base, token, jobs = {};
const wrong = [];
let last = null;
async function open(hash = '', { width = 1600, height = 1000, ...more } = {}) {
  const context = await browser.newContext({ viewport: { width, height }, ...more }), p = last = await context.newPage();
  p.setDefaultTimeout(8000);
  p.on('pageerror', (e) => wrong.push(e.message));
  if (process.env.PAGE === 'src') {
    await p.route((u) => u.origin + '/' === base && /^\/([\w-]+\.(js|css))?$/.test(u.pathname) && !u.search, async (r) => {
      const f = path.join(root, 'src/webui/static', new URL(r.request().url()).pathname.slice(1) || 'index.html');
      if (fs.existsSync(f)) await r.fulfill({ contentType: TYPES[f.split('.').pop()], body: fs.readFileSync(f) }); else await r.continue();
    });
  }
  await p.goto(base + '?token=' + token + hash);
  await p.waitForFunction(() => state.loaded);
  await p.evaluate(() => loadLibrary());
  return p;
}
const go = async (p, hash) => { await p.evaluate((h) => { location.hash = h; }, hash); await wait(120); };
const back = async (p) => { await p.evaluate(() => history.back()); await wait(250); };
const spot = (p) => p.evaluate(() => location.pathname + (decodeURIComponent(location.hash) || '#downloads'));
// Somewhere, and with something to see there.
async function isAt(p, hash, what = '') {
  // The address changes a moment before the page hears of it.
  const there = async () => await spot(p) === '/' + hash && p.evaluate(() => (history.state || {}).step === stepped);
  for (let i = 0; !await there() && i < 20; i++) await wait(100);
  assert.strictEqual(await spot(p), '/' + hash, what);
  const text = await p.evaluate(() => [...document.querySelectorAll('main .view')].filter((v) => !v.hidden).map((v) => v.innerText.trim()).join(''));
  assert(text && !/isn’t there any more/.test(text), what + ': ' + text.slice(0, 80));
}
const press = async (p, id) => { await p.click('#' + id); await wait(250); };
const playing = (p) => p.evaluate(() => !document.querySelector('#player').hidden);
const item = (p, kind) => p.evaluate((k) => L.items.find((i) => i.kind === k && (k !== 'music' || i.entries.length > 1)).id, kind);
const PHONE = { width: 390, height: 800, hasTouch: true, isMobile: true };

async function tries(p, begin) {
  const song = () => p.evaluate(() => songs() && songs().now.replace(/^.*\//, '').slice(0, 2));
  const started = async (was) => {
    await p.waitForFunction((w) => P.plays && !video.paused && songs() && songs().now.replace(/^.*\//, '').slice(0, 2) !== w, was);
    return song();
  };
  const over = async () => { await p.evaluate(() => { video.currentTime = duration() - 0.3; }); };
  await begin(p);
  assert.strictEqual(await started(''), '01');
  assert(await p.isVisible('.p-order'));
  await over();
  assert.strictEqual(await started('01'), '02');
  await p.click('[aria-label="Previous song"]');
  assert.strictEqual(await started('02'), '01');
  assert(await p.isDisabled('[aria-label="Previous song"]'));

  // Each once, and back the same way.
  await p.click('[aria-label=Shuffle]');
  const heard = ['01'];
  for (let i = 0; i < 4; i++) { await over(); heard.push(await started(heard[i])); }
  assert.deepStrictEqual([...heard].sort(), ['01', '02', '03', '04', '05'], heard.join());
  assert(await p.isDisabled('[aria-label="Next song"]'));
  for (const was of [3, 2]) { await p.evaluate(() => godlPlay('previous')); assert.strictEqual(await started(heard[was + 1]), heard[was]); }
  await p.evaluate(() => godlPlay('next'));
  assert.strictEqual(await started(heard[2]), heard[3]);
  await over();
  assert.strictEqual(await started(heard[3]), heard[4]);

  // Over again, in another order.
  await p.click('[aria-label=Repeat]');
  await over();
  const first = await started(heard[4]), again = [first];
  for (let i = 0; i < 4; i++) { await p.click('[aria-label="Next song"]'); again.push(await started(again[i])); }
  assert.strictEqual(new Set(again).size, 5, again.join());
  // Just this one.
  await p.click('[aria-label="Repeat all of them"]');
  await over();
  await p.waitForFunction(() => video.currentTime < 3 && !video.paused);
  assert.strictEqual(await song(), again[4]);
  assert.deepStrictEqual(await p.evaluate(() => { const { shuffle, repeat } = JSON.parse(localStorage.getItem('godl')); return [shuffle, repeat]; }), [true, 'one']);
  await p.context().close();
}

const tests = {
  async 'a download is closed by ✕, the arrow, Escape and Back'() {
    for (const width of [1600, 1000, 390]) {
      for (const way of ['button', 'Escape', 'Back']) {
        const p = await open('', { width });
        await go(p, '#downloads/' + jobs.film);
        if (way === 'button') await press(p, width > 1240 ? 'd-close' : 'd-back');
        else if (way === 'Escape') { await p.keyboard.press('Escape'); await wait(250); } else await back(p);
        await isAt(p, '#downloads', way + ' at ' + width);
        // And when it was opened by its address.
        if (way !== 'Back') {
          const q = await open('#downloads/' + jobs.film, { width });
          if (way === 'button') await press(q, width > 1240 ? 'd-close' : 'd-back'); else await q.keyboard.press('Escape');
          await isAt(q, '#downloads', way + ' at ' + width + ', by its address');
          await q.context().close();
        }
        await p.context().close();
      }
    }
  },

  async 'the arrow leads up from every page'() {
    let p = await open();
    const all = await p.evaluate(() => Object.entries(PAGES).flatMap(([v, ps]) => Object.keys(ps).filter(Boolean).map((n) => '#' + v + '/' + n)));
    assert(all.length > 10, all.join());
    await p.context().close();
    for (const hash of [...all, '#remote', '#share', '#watch/item', '#watch/item/film:gone', '#watch/follow/gone', '#devices/to/gone', '#remote/gone/a', '#settings/nonsense', '#constructor']) {
      p = await open('#downloads');
      await go(p, hash);
      await wait(300);
      const was = await spot(p);
      assert(was.startsWith('/#'), hash);
      if (await p.isVisible('#h-back')) {
        await press(p, 'h-back');
        const now = await spot(p);
        assert(now.startsWith('/#') && now !== was, hash + ' stayed at ' + now);
        assert(/^\/#(watch|devices|settings|downloads|remote)/.test(now), hash + ' led to ' + now);
        await isAt(p, now.slice(1), hash);
      }
      // Or out of the page again, where it was the first.
      await back(p).catch(() => {});
      await wait(100);
      assert(/^about:blank$|^http:\/\/[\d.:]+\/(#|$)/.test(p.url()), hash + ', then Back: ' + p.url());
      await p.context().close();
    }
  },

  async 'the form for a new download goes back to where it was opened'() {
    const p = await open('#watch');
    for (const way of ['#new-close', 'Escape']) {
      await go(p, '#new');
      if (way[0] === '#') await p.click(way); else { await p.evaluate(() => document.activeElement.blur()); await p.keyboard.press('Escape'); }
      await isAt(p, '#watch', way);
    }
    await p.context().close();
  },

  async 'a film or album leads back to where it was opened from'() {
    for (const kind of ['film', 'series', 'music']) {
      for (const from of ['#watch', '#watch/library', '#watch/find/the']) {
        for (const way of ['arrow', 'Back', 'Escape', 'arrow after playing']) {
          const p = await open(from), id = await item(p, kind);
          await go(p, '#watch/item/' + encodeURIComponent(id));
          await isAt(p, '#watch/item/' + id);
          if (way === 'arrow after playing') {
            await p.click('#watch-item .cta');
            await wait(200);
            assert(await playing(p));
            await press(p, 'p-close');
            assert(!await playing(p));
            await isAt(p, '#watch/item/' + id);
          }
          if (way === 'Back') await back(p); else if (way === 'Escape') await p.keyboard.press('Escape'); else await press(p, 'h-back');
          await isAt(p, from, kind + ' from ' + from + ' by ' + way);
          await p.context().close();
        }
      }
      // By its address there's nowhere it came from.
      const p = await open(), id = await item(p, kind), q = await open('#watch/item/' + encodeURIComponent(id));
      await press(q, 'h-back');
      await isAt(q, '#watch/library');
      await press(q, 'h-back');
      await isAt(q, '#watch');
      await p.context().close();
      await q.context().close();
    }
  },

  async 'the arrow still knows the way after the page was loaded again'() {
    const p = await open('#watch/find/the'), id = await item(p, 'series');
    await go(p, '#watch/item/' + encodeURIComponent(id));
    await p.reload();
    await p.waitForFunction(() => state.loaded);
    await press(p, 'h-back');
    await isAt(p, '#watch/find/the');
    await p.context().close();
  },

  async 'a download that isn’t there says so'() {
    for (const width of [1600, 390]) {
      const p = await open('', { width });
      await go(p, '#downloads/gone');
      assert(await p.isVisible('#d-lost') && !await p.isVisible('#vessel'));
      await p.click('#d-lost button');
      await isAt(p, '#downloads');
      await go(p, '#downloads/' + jobs.film);
      assert(await p.isVisible('#vessel') && !await p.isVisible('#d-lost'));
      // Taken off the list by someone else.
      const id = await add('/slow/' + width);
      await p.waitForFunction((i) => state.jobs.has(i), id);
      await go(p, '#downloads/' + id);
      godl('remove', id);
      await p.waitForFunction((i) => !state.jobs.has(i), id);
      assert(await p.isVisible('#d-lost'));
      await isAt(p, '#downloads/' + id);
      // And from here.
      const own = await add('/slow/own' + width);
      await p.waitForFunction((i) => state.jobs.has(i), own);
      await go(p, '#downloads');
      await go(p, '#downloads/' + own);
      await p.click('#d-acts .act:last-child');
      await p.click('#ask-acts button:first-child');
      await isAt(p, '#downloads');
      await p.context().close();
    }
  },

  async 'menus, dialogs and selecting take one step back each'() {
    const p = await open();
    await go(p, '#watch');
    await go(p, '#downloads');
    await p.click('#job-more');
    assert(await p.isVisible('#menu'));
    await back(p);
    assert(!await p.isVisible('#menu'));
    await isAt(p, '#downloads');
    // Another section, opened from under a long press.
    await p.evaluate((id) => selectJob(id, true), jobs.film);
    assert(await p.isVisible('#selbar'));
    await p.click('.nav a[data-view=settings]');
    await isAt(p, '#settings');
    assert(!await p.isVisible('#selbar'));
    await back(p);
    await isAt(p, '#downloads');
    await back(p);
    await isAt(p, '#watch', 'nothing was left to close');
    await p.context().close();
  },

  async 'folders on a server'() {
    const p = await open('#devices');
    await go(p, '#remote');
    await isAt(p, '#remote/dav');
    await p.waitForSelector('#entries a');
    for (const name of ['Deep', 'Deeper']) { await p.click('#entries a:has-text("' + name + '")'); await p.waitForFunction((n) => $('browse-name').textContent === n && browse.entries, name); }
    await isAt(p, '#remote/dav/Deep/Deeper');
    await press(p, 'browse-up');
    await isAt(p, '#remote/dav/Deep');
    await p.click('#entries a:has-text("Deeper")');
    await wait(200);
    // Through the links above the list, which goes forward, and then up.
    await p.click('#crumbs a:first-of-type');
    await isAt(p, '#remote/dav');
    await press(p, 'h-back');
    await isAt(p, '#devices');
    await p.context().close();
  },

  async 'all the dots go at once'() {
    const p = await open();
    await p.waitForSelector('.new:not([hidden])');
    let asked = 0;
    p.on('request', (r) => { if (r.url().endsWith('/jobs/action')) asked++; });
    await p.click('#job-more');
    await p.click('#menu button:has-text("Mark all as seen")');
    await p.waitForFunction(() => !document.querySelector('.row .new:not([hidden])'));
    await wait(1200);
    assert.strictEqual(asked, 1);
    assert.strictEqual(await p.evaluate(() => [...state.jobs.values()].filter((j) => j.fresh).length), 0);
    await p.click('#job-more');
    assert.strictEqual(await p.locator('#menu button:has-text("Mark all")').count(), 0);
    await p.context().close();
  },

  async 'songs of an album: in order, shuffled, and over again'() {
    const q = await open(), id = await item(q, 'music');
    await q.context().close();
    await tries(await open('#watch/item/' + encodeURIComponent(id)), (p) => p.click('#watch-item .cta'));
  },
  async 'songs of a folder: in order, shuffled, and over again'() {
    await tries(await open('#downloads/' + jobs.songs), async (p) => {
      await p.click('#d-acts .act:has-text("Play"), #d-acts .act:has-text("Watch")');
      await p.waitForFunction(() => P.files.length === 5);
      await p.evaluate(() => playFile(P.files[0].file));
    });
  },
  async 'speed'() {
    const p = await open();
    await p.evaluate(() => { const i = L.items.find((n) => n.kind === 'series'); playEntry(i, i.entries[0]); });
    const runs = () => p.waitForFunction(() => P.plays && !video.paused && video.readyState > 2 && video.currentTime > 0);
    // How much film goes by in a second.
    const rate = async () => {
      await runs();
      return p.evaluate(async () => {
        const a = now(), t = performance.now();
        await new Promise((done) => setTimeout(done, 3000));
        return ((now() - a) * 1000) / (performance.now() - t);
      });
    };
    const near = (is, want, what) => { console.log('   ', what, is.toFixed(2)); assert(Math.abs(is - want) < want * 0.12, what + ' at ' + is); };
    await runs();
    assert.strictEqual(await p.evaluate(() => P.direct), false);
    near(await rate(), 1, 'repackaged, usual');
    await p.selectOption('#p-speed', '4');
    near(await rate(), 4, 'repackaged, 4×');
    assert.strictEqual(await p.innerText('#p-speed-now'), '4×');
    await p.evaluate(() => seekTo(70));
    await p.waitForFunction(() => now() > 69 && now() < 80 && video.readyState > 2);
    near(await rate(), 4, 'after a seek');
    await p.evaluate(() => { const i = L.items.find((n) => n.kind === 'series'); playEntry(i, i.entries[1]); });
    near(await rate(), 4, 'the next episode');
    await p.evaluate(() => { convertIt(); load(10); });
    near(await rate(), 4, 'converted');
    // Not the old one, which may come first and can't be played as it is.
    await p.evaluate(() => { const i = L.items.find((n) => n.kind === 'film' && /\.mp4$/.test(n.entries[0].file)); playEntry(i, i.entries[0]); });
    await p.waitForFunction(() => P.direct);
    near(await rate(), 4, 'as it is');
    for (const [key, want] of [['<', 3.5], ['>', 4], ['>', 4]]) { await p.keyboard.press(key); assert.strictEqual(await p.evaluate(() => video.playbackRate), want); }
    // A song isn't to run like the film before it.
    await p.evaluate(() => { const i = L.items.find((n) => n.kind === 'music'); playEntry(i, i.entries[0]); });
    await p.waitForFunction(() => P.info && !P.info.video);
    near(await rate(), 1, 'a song after it');
    await p.context().close();
  },

  // Telegram itself is only made up here.
  async 'Telegram is connected, and sent to'() {
    const p = await open('#settings'), asked = [], look = async (name) => { if (process.env.LOOK) { await wait(400); await p.screenshot({ path: path.join(process.env.LOOK, name + '.png') }); } };
    let now = { state: 'off' };
    await p.route('**/api/telegram**', async (r) => {
      const q = r.request(), to = q.method() + ' ' + new URL(q.url()).pathname.replace('/api/telegram', '');
      if (q.method() !== 'GET') asked.push([to, q.postDataJSON()]);
      if (to === 'POST /connect') now = { state: 'code', bot: 'my_godl_bot', code: '7K2M-QX4D' };
      if (to === 'DELETE /code' || to === 'DELETE ') now = { state: 'off' };
      await r.fulfill({ json: now });
    });
    const card = p.locator('section[aria-labelledby=h-telegram]');
    await p.evaluate(() => askTelegram());
    await p.click('#tg-form .cta');
    assert.match(await p.textContent('#tg-msg'), /token/);
    await card.scrollIntoViewIfNeeded();
    await look('tg-form');
    await p.fill('#tg-token', '123:abc'); await p.fill('#tg-id', '12345'); await p.fill('#tg-hash', 'abcdef');
    await p.click('#tg-form .cta');
    await p.waitForSelector('#tg-code output');
    assert.deepStrictEqual(asked.pop(), ['POST /connect', { token: '123:abc', api_id: '12345', api_hash: 'abcdef' }]);
    assert.deepStrictEqual(await p.evaluate(() => [$('tg-token').value, $('tg-hash').value, $('tg-form').hidden]), ['', '', true]);
    await look('tg-code');
    now = { state: 'on', bot: 'my_godl_bot', chat: 'My videos', waiting: 2, error: '' };
    await p.waitForSelector('#tg-to');
    assert.match(await card.innerText(), /@my_godl_bot posts in My videos/);
    // What's sent, and what goes then, each in a menu.
    for (const [id, key, says, is] of [['tg-which', 'telegram_send', 'Everything', 'all'], ['tg-delete', 'telegram_delete', 'Only from channels you follow', 'followed']]) {
      await p.click('#' + id);
      await p.locator('#menu button', { hasText: says }).click();
      await p.waitForFunction(([k, v]) => state.info.settings[k] === v, [key, is]);
      assert.match(await p.textContent('#' + id), new RegExp(says));
    }
    await look('tg-on');

    await go(p, '#downloads');
    await p.evaluate(() => { onFeed.push(() => { TG.on = true; page.classList.add('has-telegram'); }); onFeed[onFeed.length - 1](); });
    await go(p, '#downloads/' + jobs.film);
    await p.waitForSelector('#d-telegram .line');
    await p.click('#d-telegram .line');
    await wait(200);
    assert.deepStrictEqual(asked.pop(), ['POST /send', { ids: [jobs.film] }]);
    const says = await p.evaluate((id) => {
      const j = state.jobs.get(id), all = [{ state: 'waiting' }, { state: 'sending', done: 43, total: 100, speed: 2.6 }, { state: 'sent' }, { state: 'failed', error: 'the bot can’t post there' }];
      return all.map((telegram) => { const x = Object.assign({}, j, { telegram }); onDetail.forEach((hear) => hear(x)); return [jobLine(x), $('d-telegram').innerText]; });
    }, jobs.film);
    const want = [[/^Waits for Telegram$/, /Don’t send it/], [/^To Telegram 43% · 22 s left$/, /Don’t send it/], [/ · In Telegram$/, /Send to Telegram again/], [/^Not in Telegram$/, /The bot can’t post there\./]];
    want.forEach((w, i) => w.forEach((re, k) => assert.match(says[i][k], re)));
    await look('tg-detail');
    const album = await p.evaluate((id) => [{ state: 'waiting' }, { state: 'sending', file: 4, files: 12, done: 43, total: 100, speed: 2.6 }]
      .map((telegram) => jobLine(Object.assign({}, state.jobs.get(id), { telegram, sound: true, files: 12 }))), jobs.film);
    assert.deepStrictEqual(album, ['Waits for Telegram · 12 songs', 'To Telegram · song 4 of 12 · 22 s left']);

    // Several at once. What isn't here can't be sent.
    await go(p, '#downloads');
    await p.evaluate(() => [...state.jobs.keys()].forEach((id) => selectJob(id, true)));
    await look('tg-bulk');
    await p.setViewportSize({ width: 360, height: 800 });
    assert(await p.evaluate(() => [...$('bulk').querySelectorAll('button')].every((b) => b.scrollWidth <= b.clientWidth)), 'the words fit');
    await look('tg-phone');
    await p.setViewportSize({ width: 1600, height: 1000 });
    await p.click('#bulk [data-action=telegram]');
    await wait(200);
    const [, { ids }] = asked.pop();
    assert(ids.includes(jobs.film) && ids.length < await p.evaluate(() => state.jobs.size));

    // A new one asks, and begins as the settings say: everything.
    await p.evaluate(() => { TG.known = { own: false, chat: 'My videos', bot: 'my_godl_bot' }; onFeed[onFeed.length - 1](); });
    const added = [], box = '#new-telegram input';
    await p.route('**/api/jobs', async (r) => { added.push(r.request().postDataJSON()); await r.fulfill({ json: { started: [], failed: [] } }); });
    for (const [send, want] of [[null, undefined], [false, false]]) {
      await go(p, '#new');
      await p.fill('#new-links', 'http://127.0.0.1:' + web.address().port + '/A%20Film%20(2001).mp4');
      await wait(600);
      assert(await p.isVisible('#new-telegram') && await p.isChecked(box));
      assert.match(await p.textContent('#new-telegram'), /To My videos, once it’s here/);
      await look('tg-new');
      if (send === false) await p.click('#new-telegram');
      await p.click('#new-submit');
      await wait(400);
      assert.strictEqual(added.pop().to_telegram, want);
    }
    await p.evaluate(() => save({ telegram_send: '' }));
    await go(p, '#new');
    assert(!await p.isChecked(box));
    await p.evaluate(() => { page.classList.remove('has-telegram'); });
    assert(!await p.isVisible('#new-telegram'), 'only with a bot');
    await p.evaluate(() => { page.classList.add('has-telegram'); });

    await go(p, '#settings');
    await p.click('#tg-off');
    await p.click('.ask .cta, .ask-acts .cta');
    await p.waitForSelector('#tg-form');
    assert.strictEqual(asked.pop()[0], 'DELETE ');
    await p.evaluate(() => save({ telegram_send: '', telegram_delete: '' }));
    await p.context().close();
  },

  async 'speed of an old film that’s decoded in the page'() {
    const p = await open(), dir = path.join(root, 'src/webui/libav');
    await p.route('**/libav/1/*', (r) => r.fulfill({
      contentType: r.request().url().endsWith('.mjs') ? 'text/javascript' : 'application/wasm',
      headers: { 'Content-Security-Policy': "default-src 'none'; script-src 'wasm-unsafe-eval'; connect-src 'self'" },
      body: require('zlib').gunzipSync(fs.readFileSync(path.join(dir, path.basename(r.request().url()) + '.gz'))),
    }));
    await p.evaluate((job) => { state.info.android = true; openPlayer({ kind: 'job', job, file: '' }, 'Old'); }, jobs.old);
    await p.waitForFunction(() => P.soft && !video.paused && now() > 0.5, null, { timeout: 20000 });
    for (const want of [1, 4, 0.5]) {
      await p.selectOption('#p-speed', String(want));
      await wait(1000);
      const is = await p.evaluate(async () => { const a = now(), t = performance.now(); await new Promise((d) => setTimeout(d, 3000)); return (now() - a) * 1000 / (performance.now() - t); });
      console.log('    decoded, ' + want + '×', is.toFixed(2));
      assert(Math.abs(is - want) < want * 0.12, want + '× was ' + is);
    }
    // Its sound takes that much less time, and is as high as it was.
    const heard = await p.evaluate(async () => {
      const { stretch } = await import('./soft.js'), rate = 48000, b = new AudioBuffer({ length: rate / 2, numberOfChannels: 2, sampleRate: rate });
      for (const c of [0, 1]) b.getChannelData(c).forEach((_, i, a) => { a[i] = Math.sin(i * 2 * Math.PI * 440 / rate) / 2; });
      return [0.25, 0.5, 1.5, 2, 4].map((by) => {
        const a = stretch(b, by).getChannelData(1);
        let ups = 0, most = 0;
        for (let i = 1; i < a.length; i++) { if (a[i - 1] < 0 && a[i] >= 0) ups++; most = Math.max(most, Math.abs(a[i] - a[i - 1])); }
        return [by, a.length / b.length * by, ups * rate / a.length, most];
      });
    });
    for (const [by, long, high, click] of heard) assert(Math.abs(long - 1) < 0.01 && Math.abs(high - 440) < 15 && click < 0.1, by + '×: ' + [long, high, click]);
    await p.context().close();
  },

  async 'on a phone everything in the player can be reached'() {
    const p = await open('', PHONE);
    for (const kind of ['film', 'music']) {
      await p.evaluate((k) => { const i = L.items.find((n) => n.kind === k); playEntry(i, i.entries[0]); }, kind);
      await p.waitForFunction(() => P.plays && !video.paused);
      const clash = await p.evaluate(() => {
        const all = [...document.querySelectorAll('#player button, #player label.rb, #player .tube')].filter((n) => n.offsetParent && n.getBoundingClientRect().width).map((n) => [n, n.getBoundingClientRect()]);
        return all.flatMap(([a, r], i) => [
          ...(r.left < 0 || r.right > innerWidth + 1 ? [(a.id || a.title) + ' sticks out'] : []),
          ...all.slice(i + 1).filter(([b, s]) => !a.contains(b) && !b.contains(a) && r.left < s.right - 1 && s.left < r.right - 1 && r.top < s.bottom - 1 && s.top < r.bottom - 1).map(([b]) => (a.id || a.title) + ' over ' + (b.id || b.title))]);
      });
      assert.deepStrictEqual(clash, []);
      if (process.env.SHOTS) await p.screenshot({ path: path.join(process.env.SHOTS, 'phone-' + kind + '.png') });
      await p.evaluate(() => closeLayer());
      await wait(200);
    }
    await p.context().close();
  },
};

// ---------- all of it ----------

let web;
async function api(method, what, body) {
  const r = await fetch(base + 'api/' + what, { method, headers: { 'Content-Type': 'application/json', cookie: 'godl_web=' + token }, body: body && JSON.stringify(body) });
  const text = await r.text();
  assert(r.ok, method + ' ' + what + ': ' + text);
  return text && JSON.parse(text);
}
async function add(what, body = {}) {
  const r = await api('POST', 'jobs', { type: 'url', links: ['http://127.0.0.1:' + web.address().port + what], ...body });
  assert(r.started && r.started.length, JSON.stringify(r));
  return r.started[0];
}

(async () => {
  make();
  web = await files();
  run('__daemon');
  await wait(1000);
  const [port, dav] = [await freePort(), await freePort()];
  godl('web', '--port', String(port), '--no-open');
  run('serve', at('dav'), '--host', '127.0.0.1', '-p', String(dav));
  await wait(500);
  godl('connection', 'add', 'dav', '--url', 'http://127.0.0.1:' + dav + '/dav/', '--password', '');
  base = 'http://127.0.0.1:' + port + '/';
  token = fs.readFileSync(at('data/webui.token'), 'utf8').trim();
  jobs.film = await add('/A%20Film%20(2001).mp4');
  jobs.old = await add('/Old%20Film%20(1999).avi');
  for (const n of [1, 2, 3]) await add('/The%20Series%20S01E0' + n + '.mkv');
  // An album, unpacked into a folder.
  browser = await chromium.launch({ args: ['--autoplay-policy=no-user-gesture-required'] });
  const p = await open();
  await p.evaluate(() => save({ unpack: true }));
  await p.context().close();
  await add('/Someone%20-%20The%20Album.zip');
  godl('webdav', 'dav', '/Songs/');
  const list = godl('list').split('\n');
  jobs.songs = list.find((l) => l.includes('/Songs/')).split(' ')[0];
  await add('/slow/always');
  for (let i = 0; (godl('list').match(/completed/g) || []).length < 7; i++) { assert(i < 60, godl('list')); await wait(500); }

  let bad = 0;
  const words = process.argv.slice(2);
  for (const [name, test] of Object.entries(tests)) {
    if (words.length && !words.some((w) => name.includes(w))) continue;
    wrong.length = 0;
    try {
      await test();
      assert.deepStrictEqual(wrong, []);
      console.log('ok   ' + name);
    } catch (e) { bad++; console.log('FAIL ' + name + '\n' + String(e.stack || e).split('\n').filter((l) => !/UtilityScript|<anonymous>/.test(l)).join('\n') + (last && !last.isClosed() ? '\n  the player: ' + await last.evaluate(() => JSON.stringify([location.hash, P.req, P.id, P.plays, video.paused, video.readyState, video.currentTime, video.error && video.error.message, $('p-why').textContent, $('p-wait').textContent, video.src])).catch(String) : '') + (wrong.length ? '\n  the page said: ' + wrong.join('; ') : '')); }
  }
  process.exitCode = bad ? 1 : 0;
})().catch((e) => { console.error(e); process.exitCode = 1; }).finally(async () => {
  if (browser) await browser.close();
  for (const c of children) c.kill();
  if (web) { web.closeAllConnections(); web.close(); }
  await wait(1000);
  fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5 });
});
