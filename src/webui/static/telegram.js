'use strict';

// Sending downloads to the user's own Telegram: connecting their bot in the
// settings, and what each download has to do with it.

const TG = { known: null, on: false, busy: false, asked: false, timer: 0 };

// ---------- in the settings ----------

const SENT = [['all', 'Everything', 'Each download, once it’s here.'],
  ['', 'Only from channels you follow', 'Any channel can be left out on its page.'],
  ['none', 'Nothing', 'Only what you choose yourself.']];
const GOES = [['', 'Nothing', 'Everything stays here too.'],
  ['followed', 'Only from channels you follow', 'Their videos go once Telegram has them.'],
  ['all', 'Everything sent by itself', 'What you send by hand stays.']];
const telegramChoice = (all, key) => all.find(([v]) => v === (state.info.settings[key] || '')) || all.find(([v]) => !v);
const telegramMenu = (id, title, all, key) => $(id).addEventListener('click', () => openMenu($(id), [
  title, ...all.map(([v, text]) => ({ text, on: telegramChoice(all, key)[0] === v, do: () => keep({ [key]: v }) })),
]));

function showTelegram(s) {
  TG.known = s;
  $('tg-form').hidden = s.state !== 'off';
  $('tg-about').hidden = s.state === 'on';
  $('tg-code').hidden = s.state !== 'code';
  $('tg-on').hidden = s.state !== 'on';
  const wrong = s.error ? sentence({ message: s.error }) : '';
  if (s.state === 'off') {
    $('tg-about').textContent = 'Your own bot sends what you download to your Telegram, so that you can watch it on any device. Up to 2 GB a file.';
    if (!TG.busy && wrong) say($('tg-msg'), wrong, 'err');
  }
  if (s.state === 'code') {
    $('tg-about').textContent = '@' + s.bot + ' is ready. Add it to your private channel as an admin that may post, then post this code there. Or send it to the bot itself.';
    $('tg-code').querySelector('output').textContent = s.code;
  }
  if (s.state === 'on') {
    $('tg-to').querySelector('small').textContent = '@' + s.bot + ' posts in ' + (s.own ? 'your chat with it' : s.chat);
    $('tg-says').hidden = !(wrong || s.waiting);
    $('tg-says').textContent = joined([s.waiting && count(s.waiting, 'download') + ' to be sent', wrong]);
    $('tg-says').classList.toggle('err', !!wrong);
  }
  clearTimeout(TG.timer);
  // It's the phone or another window where that's done.
  if (s.state === 'code' || s.waiting) TG.timer = setTimeout(askTelegram, 1500);
}
async function askTelegram() {
  clearTimeout(TG.timer);
  if (here.view !== 'settings') return;
  const was = TG.known && TG.known.state;
  try {
    const s = await api('GET', 'api/telegram');
    showTelegram(s);
    if (was === 'code' && s.state === 'on' && !s.error) toast('Telegram is connected');
  } catch { TG.timer = setTimeout(askTelegram, 5000); }
}
async function telegram(method, path, body, msg) {
  if (TG.busy) return false;
  TG.busy = true;
  try {
    showTelegram(await api(method, 'api/telegram' + path, body));
    return true;
  } catch (err) {
    if (msg) say(msg, sentence(err), 'err'); else sorry(err);
    return false;
  } finally { TG.busy = false; }
}

$('tg-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  const msg = $('tg-msg');
  for (const [id, needs] of [['tg-token', 'Paste the bot’s token first.'], ['tg-id', 'The API ID is missing.'], ['tg-hash', 'The API hash is missing.']]) {
    if (!field(id)) { say(msg, needs, 'err'); $(id).focus(); return; }
  }
  say(msg, 'Signing your bot in…');
  if (!await telegram('POST', '/connect', { token: field('tg-token'), api_id: field('tg-id'), api_hash: field('tg-hash') }, msg)) return;
  for (const id of ['tg-token', 'tg-id', 'tg-hash']) $(id).value = '';
  say(msg, '');
});
$('tg-copy').addEventListener('click', async () => { if (await copyText(TG.known.code)) toast('Code copied'); });
$('tg-stop').addEventListener('click', () => telegram('DELETE', '/code'));
$('tg-to').addEventListener('click', async () => {
  if (await ask('Send to another place?', 'You get a new code to post there. Until then nothing is sent.', [['Get a code', true, 'cta']])) telegram('POST', '/connect', {});
});
$('tg-off').addEventListener('click', async () => {
  if (await ask('Disconnect Telegram?', 'The bot is signed out and forgotten here. What it has sent stays in Telegram.', [['Disconnect', true, 'cta']])) telegram('DELETE', '');
});

onSettings.push(() => {
  for (const [id, all, key] of [['tg-which', SENT, 'telegram_send'], ['tg-delete', GOES, 'telegram_delete']]) {
    const [, name, says] = telegramChoice(all, key);
    $(id).querySelector('small').textContent = name + '. ' + says;
  }
  if (!TG.busy) askTelegram();
});
telegramMenu('tg-which', 'What’s sent by itself', SENT, 'telegram_send');
telegramMenu('tg-delete', 'What’s deleted here', GOES, 'telegram_delete');
window.addEventListener('hashchange', () => { if (here.view === 'settings') askTelegram(); });

// ---------- a download ----------

// What becomes of one, or nothing if it isn't for Telegram.
function inTelegram(j) {
  const t = j.telegram;
  if (!t) return '';
  const songs = j.sound && j.files > 1;
  if (t.state === 'waiting' && songs) return 'Waits for Telegram · ' + count(j.files, 'song');
  if (t.state === 'sending') {
    if (!t.total) return 'To Telegram';
    const far = t.files > 1 && t.file ? '· ' + (songs ? 'song ' : 'file ') + t.file + ' of ' + t.files : percent(t.done, t.total);
    return joined(['To Telegram ' + far, t.speed > 0 && left(Math.round((t.total - t.done) / t.speed))]);
  }
  return { waiting: 'Waits for Telegram', sent: 'In Telegram', failed: 'Not in Telegram' }[t.state];
}

async function toTelegram(ids, stop) {
  try {
    await api('POST', 'api/telegram/' + (stop ? 'stop' : 'send'), { ids });
    toast(stop ? 'It isn’t sent' : count(ids.length, 'download') + ' on the way to Telegram');
    return true;
  } catch (err) { sorry(err); return false; }
}

onDetail.push((j) => {
  const t = j.telegram || {}, goes = t.state === 'waiting' || t.state === 'sending';
  const shows = isHere(j) && (TG.on || !!t.state);
  const says = t.state === 'failed' ? sentence({ message: t.error }) : inTelegram(j);
  $('d-telegram').hidden = !shows;
  if (!shows) return;
  const line = $('d-telegram').firstElementChild;
  line.querySelector('b').firstChild.data = goes ? 'Don’t send it' : t.state === 'sent' ? 'Send to Telegram again' : 'Send to Telegram';
  line.querySelector('small').textContent = says;
  line.querySelector('small').classList.toggle('bad', t.state === 'failed');
});
$('d-telegram').firstElementChild.addEventListener('click', () => {
  const j = state.jobs.get(D.id), t = j && j.telegram;
  if (j) toTelegram([j.id], !!t && (t.state === 'waiting' || t.state === 'sending'));
});

onFeed.push((data) => {
  TG.on = !!data.telegram;
  page.classList.toggle('has-telegram', TG.on);
});

// ---------- a new download ----------

// As the settings say, unless it's said otherwise for this one.
const sendsAll = () => state.info.settings.telegram_send === 'all';
function showSending() {
  const line = $('new-telegram'), s = TG.known;
  line.hidden = onlyTorbox();
  line.querySelector('input').checked = chosen.telegram === null ? sendsAll() : chosen.telegram;
  const to = s && (s.own ? 'your chat with @' + s.bot : s.chat);
  line.querySelector('small').textContent = to ? 'To ' + to + ', once it’s here' : 'Once it’s here';
}
$('new-telegram').querySelector('input').addEventListener('change', (e) => { chosen.telegram = e.target.checked; });
onNew.push(() => {
  showSending();
  // Where that is, is only known once it was asked.
  if (!TG.on || TG.known || TG.asked) return;
  TG.asked = true;
  api('GET', 'api/telegram').then((s) => { TG.known = s; showSending(); }, () => { TG.asked = false; });
});
onSettings.push(showSending);
onForm.push((body) => {
  if (TG.on && !$('new-telegram').hidden && chosen.telegram !== null && chosen.telegram !== sendsAll()) body.to_telegram = chosen.telegram;
});
