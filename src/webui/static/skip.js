'use strict';

// Sponsor parts in YouTube videos. godl says with what's played where they
// are, and they're skipped when it comes to them. One that's gone to by hand
// plays, and so does the rest of one that a jump didn't quite get past.

const skipping = {
  plays: null,   // the part that isn't skipped now
  last: null,    // the one skipped last, for going back to it
  aim: 0,        // where a jump was to end, if the stream began before that
  timer: 0,
};
const sponsorParts = () => (P.info && P.info.skip) || [];
// The last bit of one isn't worth a jump, and keeps it from going round in
// circles there.
const partAt = (t) => sponsorParts().find(([from, to]) => t >= from && t < to - 0.5) || null;

// Somebody goes to another place.
function wentTo(t) {
  skipping.aim = 0;
  skipping.plays = partAt(t);
}

function skipSponsor(part) {
  seekTo(part[1]);
  // A picture that's copied begins at a keyframe, which may be in it yet, or
  // even before it.
  skipping.plays = skipping.last = part;
  skipping.aim = Math.min(part[1], (duration() || Infinity) - 0.5);
  $('p-skipped').hidden = false;
  clearTimeout(skipping.timer);
  skipping.timer = setTimeout(hideSkipped, 8000);
}
const hideSkipped = () => { $('p-skipped').hidden = true; };
$('p-unskip').addEventListener('click', () => {
  hideSkipped();
  if (!skipping.last) return;
  seekTo(skipping.last[0]);
  skipping.plays = skipping.last;
  video.play().catch(() => {});
  // The button is gone, and the keys are the player's.
  $('player').focus({ preventScroll: true });
});

video.addEventListener('timeupdate', () => {
  if (!sponsorParts().length || P.seeking || video.seeking || !P.plays) return;
  const t = now();
  if (skipping.aim) {
    const to = skipping.aim - P.offset, b = video.buffered;
    if (t >= skipping.aim - 0.5) skipping.aim = 0;
    else if (!P.whole) {
      for (let i = 0; i < b.length; i++) {
        if (to > b.start(i) && to < b.end(i)) { skipping.aim = 0; video.currentTime = to; break; }
      }
      return;
    }
  }
  const part = partAt(t);
  if (skipping.plays && t >= skipping.plays[1] - 0.5) skipping.plays = null;
  if (part && part !== skipping.plays && !video.paused) skipSponsor(part);
});
// The browser's own controls, such as an iPhone's, go elsewhere without a
// word. Those jumps of ours end outside of any, but for one at the very end.
video.addEventListener('seeking', () => {
  const part = partAt(now());
  if (part && !skipping.aim) skipping.plays = part;
});
video.addEventListener('emptied', () => {
  // A seek in a stream empties it too, and is no other video.
  if (!P.id) { Object.assign(skipping, { plays: null, last: null, aim: 0 }); hideSkipped(); }
});

// ---------- in the settings ----------

const SPONSORS = [['', 'Off', 'Nothing is done about ads and “please subscribe” inside of videos.'],
  ['skip', 'Skip them', 'Skipped when you watch here or in mpv. They stay in the file.'],
  ['cut', 'Cut them out', 'Left out of new downloads. Of other videos they’re skipped when you watch.']];
onSettings.push((s) => {
  const [, name, says] = SPONSORS.find(([v]) => v === s.sponsors) || SPONSORS[0];
  $('s-sponsors').querySelector('em').textContent = name;
  $('s-sponsors').querySelector('small').textContent = says;
  $('s-sponsors-cut').hidden = s.sponsors !== 'cut';
});
$('s-sponsors').addEventListener('click', () => openMenu($('s-sponsors'), [
  'Sponsor parts in YouTube videos',
  ...SPONSORS.map(([v, text]) => ({ text, on: (state.info.settings.sponsors || '') === v, do: () => keep({ sponsors: v }) })),
]));

// ---------- for what's already here ----------

async function findSponsors(id) {
  toast('Asking SponsorBlock…');
  try {
    const { parts, other } = await api('POST', 'api/jobs/' + encodeURIComponent(id) + '/sponsors', {});
    toast(parts ? 'Found ' + count(parts, 'sponsor part') + ', skipped when you watch it' : other ? 'What’s marked doesn’t fit: this video has another length' : 'Nobody has marked any in it');
  } catch (err) { sorry(err); }
}
