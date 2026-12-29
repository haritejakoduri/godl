'use strict';

// What a video site refused: why, and what can be done about it. godl can
// use the sign-in of a browser on the computer it runs on, which one is
// chosen in the settings.

const browsers = () => (inApp() ? [] : state.info.browsers || []);
const signIn = () => state.info.settings.sign_in_with;
const calledBrowser = (id) => (browsers().find((b) => b.id === id) || { name: id && id[0].toUpperCase() + id.slice(1) }).name;
const refusedOnes = () => [...state.jobs.values()].filter((j) => j.refused);

function showSignIn() {
  const on = signIn();
  $('card-sites').hidden = inApp() || (!on && !browsers().length);
  $('s-signin').querySelector('em').textContent = on ? calledBrowser(on) : 'Off';
  $('s-signin').querySelector('small').textContent = on ? 'Sign in to YouTube in ' + calledBrowser(on) + ' first, with a spare account if you can.'
    : 'For videos that need an account, or when a site takes godl for a bot.';
}

// Before the first one is used, what that means is said. True once it is.
async function useBrowser(id) {
  if (id === signIn()) return true;
  const name = calledBrowser(id);
  if (id && !signIn()) {
    const yes = await ask('Use your ' + name + ' sign-in?', 'A site then sees your downloads as yours, and Google can restrict an account for that: use a spare one. Sign in there in ' + name + ' first. godl sends the sign-in to the video’s own site only.'
      + (id === 'firefox' || id === 'safari' ? '' : ' On Windows, ' + name + ' often keeps it locked; Firefox usually works.'), [['Use ' + name, true, 'cta']]);
    if (!yes) return false;
  }
  await keep({ sign_in_with: id }, id ? 'Video sites get your ' + name + ' sign-in now' : 'Video sites get no sign-in now');
  return signIn() === id;
}
function pickBrowser(by, then, more) {
  const to = (id) => async () => { if (await useBrowser(id) && then) then(); };
  openMenu(by, [
    'Sign in to video sites with',
    ...(then ? [] : [{ text: 'Off', on: !signIn(), do: to('') }]),
    ...browsers().map((b) => ({ text: b.name, on: b.id === signIn(), do: to(b.id) })),
    ...(more ? [null, more] : []),
  ]);
}
$('s-signin').addEventListener('click', () => pickBrowser($('s-signin')));

async function retryRefused() {
  try {
    const { ok } = await api('POST', 'api/jobs/action', { ids: [], action: 'retry-refused' });
    toast(ok > 1 ? 'Trying them again, one at a time at first' : 'Trying it again');
  } catch (err) { sorry(err); }
}

// ---------- above the downloads ----------

const refusedLast = { last: {} };
function showRefused() {
  const all = refusedOnes(), n = all.length, on = signIn(), can = browsers().length > 0;
  const sites = new Set(all.map((j) => j.refusal[1])), bot = all.some((j) => j.refused === 'bot');
  set(refusedLast, 'all', [n, [...sites].join(), bot, on, can].join('|'), () => {
    $('refused').hidden = !n;
    if (!n) return;
    const [title, says] = $('refused').querySelectorAll('span, small');
    title.textContent = (sites.size === 1 ? [...sites][0] : 'Video sites') + ' refused ' + (n === 1 ? 'a video' : n + ' videos');
    const them = n === 1 ? 'it' : 'them';
    says.textContent = on && !bot ? 'Your ' + calledBrowser(on) + ' sign-in has to be one that may see ' + them + '.'
      : on ? 'godl can try ' + them + ' with your ' + calledBrowser(on) + ' sign-in.'
      : bot ? 'It takes godl for a bot. ' + (can ? 'Signing in with a browser usually helps.' : 'Waiting a while helps, or turning off a VPN.')
        : 'Only an account that may see ' + them + ' helps.';
    if (!on && bot && sites.size > 1) says.textContent = says.textContent.replace('It takes', 'They take');
    $('refused').querySelector('button').textContent = on || !can ? (n === 1 ? 'Try again' : 'Try all again') : 'Choose a browser';
  });
}
$('refused').querySelector('button').addEventListener('click', (e) => {
  if (signIn() || !browsers().length) retryRefused();
  else pickBrowser(e.currentTarget, () => {}, { text: refusedOnes().length === 1 ? 'Just try again' : 'Just try all again', icon: 'retry', do: retryRefused });
});

// ---------- one that's open ----------

onDetail.push((j) => {
  const box = $('d-said'), on = signIn(), can = browsers().length > 0;
  set(D, 'said', j.refused ? [...j.refusal, on, can, j.retry > 0].join('|') : '', (v) => {
    box.hidden = !v;
    if (!v) return box.replaceChildren();
    const again = () => jobAction([j.id], 'retry'), [, site, said] = j.refusal;
    const go = on ? button('Try again with ' + calledBrowser(on), '', again, 'cta') : can ? button('Use my browser’s sign-in', '', (e) => pickBrowser(e.currentTarget, again), 'cta') : null;
    const later = j.refused !== 'bot' ? '' : (go && !on ? 'Or turn off a VPN and wait' : 'Turning off a VPN can help, and so can waiting')
      + (j.retry > 0 ? ': godl tries it again later by itself.' : ', and then try again.');
    box.replaceChildren(...[
      el('p', { class: 'hint', text: 'What ' + site + ' said' }), el('p', { text: '“' + said + '”' }), go, later ? el('p', { class: 'hint', text: later }) : null,
    ].filter(Boolean));
  });
});

onFeed.push(showRefused);
onStart.push(() => { showSignIn(); showRefused(); });
onSettings.push(() => { showSignIn(); if (state.loaded) { showRefused(); renderDetail(); } });
