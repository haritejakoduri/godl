'use strict';

// How pages, the panel of a download and rows come and go. Everything is in
// its place at once, to be read and used; it only looks as if it still
// moved. Nothing but transform and opacity, which cost no layout.

const COMES = 'cubic-bezier(0.2, 0.8, 0.3, 1)';
const moves = (node, from, ms, to) => (lessMotion.matches || document.hidden || !node.animate ? null
  : node.animate([from, to || { transform: 'none', opacity: 1 }], { duration: ms, easing: COMES }));

// A page that's been come to.
function pageComes(from) {
  if (!from.view) return;
  const { view, name } = here;
  if (from.view === view && from.name === name) return;
  // Not all of Downloads: its panel has a place of its own on the screen.
  const node = view === 'downloads' ? $('list') : (PAGES[view] && $(view + '-' + (name || 'home'))) || $('view-' + view);
  moves(node, { transform: 'translateY(10px)', opacity: 0 }, 200);
}

// The panel of a download. It's closed at once for all but the eye.
let panelGoes = null;
function movePanel(on, was) {
  const box = $('detail');
  if (on) {
    if (panelGoes) panelGoes.cancel();
    if (!box.hidden && !panelGoes) return;
    panelGoes = null;
    box.hidden = box.inert = false;
    if (here.view) moves(box, beside.matches ? { transform: 'translateX(28px)', opacity: 0 } : { transform: 'translateY(14px)', opacity: 0 }, 220);
    return;
  }
  // With the page it was on, it's simply gone.
  const a = was && beside.matches && here.view === 'downloads' && !panelGoes ? moves(box, { transform: 'none', opacity: 1 }, 160, { transform: 'translateX(28px)', opacity: 0 }) : null;
  if (!a) { if (!panelGoes || here.view !== 'downloads') box.hidden = true; return; }
  panelGoes = a;
  box.inert = true;
  const gone = () => { if (panelGoes !== a) return; panelGoes = null; box.hidden = true; box.inert = false; };
  a.onfinish = gone;
}

// Rows that came, and those that made way for them. `lists` are of the ids
// in each part of the list. Answers with what to do once they're drawn.
let rowsWere = null;
function rowsMove(lists) {
  const key = lists.map((ids) => ids.join()).join('|'), was = rowsWere;
  rowsWere = { key, ids: new Set([].concat(...lists)), all: state.jobs.size };
  // Only when something came or went, and not when other ones are looked for.
  if (!was || was.key === key || lessMotion.matches || document.hidden || here.view !== 'downloads' || state.jobs.size > 2000) return null;
  const same = [...rowsWere.ids].filter((id) => !was.ids.has(id)).length + [...was.ids].filter((id) => !rowsWere.ids.has(id)).length;
  if (same > 8 || $('job-filter').value) return null;
  const high = window.innerHeight, before = new Map();
  for (const [id, row] of state.rows) {
    const { top, bottom } = row.li.getBoundingClientRect();
    if (bottom > 0 && top < high && bottom > top) before.set(id, top);
  }
  return () => {
    const steps = [];
    for (const [id, row] of state.rows) {
      const at = before.get(id);
      if (at === undefined && was.ids.has(id)) continue;
      const { top, bottom } = row.li.getBoundingClientRect();
      if (top > high || bottom < 0) continue;
      if (at === undefined) steps.push([row.li, { transform: 'translateY(-12px)', opacity: 0 }]);
      else if (Math.abs(at - top) > 1) steps.push([row.li, { transform: 'translateY(' + (at - top) + 'px)', opacity: 1 }]);
    }
    for (const [li, from] of steps) moves(li, from, 260);
  };
}
