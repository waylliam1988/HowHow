import { array, choice, nullable, number, optional, shape, string, unrestricted } from './validation.js';

/** @typedef {import('./validation.js').Checked<typeof documentKind>} DocumentKind */
/** @typedef {import('./validation.js').Checked<typeof rectFields>} DockRect */
/** @typedef {import('./validation.js').Checked<typeof tabFields>} DockTab */
/** @typedef {import('./validation.js').Checked<typeof paneFields>} DockPane */
/** @typedef {import('./validation.js').Checked<typeof layoutFields>} DockLayout */

const documentKind = choice('guide', 'changes', 'review', 'git', 'tool', 'summary', 'file', 'files', 'terminal', 'info');
const view = choice('collapsed', 'expanded');
const mode = choice('push', 'fullscreen');
const rectFields = shape({ x: number, y: number, width: number, height: number });
const legacyTab = shape({ kind: documentKind, reference: optional(string), scrollTop: optional(number) });
const legacyLayout = shape({ version: optional(unrestricted), view, mode, tabs: array(unrestricted), selected: optional(unrestricted) });
const tabFields = shape({ id: string, kind: documentKind, reference: string, scrollTop: number, title: optional(string) });
const paneFields = shape({ id: string, tabs: array(string), selected: nullable(string), share: number, stripScroll: optional(number) });
const layoutFields = shape({ version: choice(2), view, mode, tabs: array(tabFields), panes: array(paneFields),
  floats: array(shape({ tab: string, rect: rectFields })), activePane: string, axis: optional(unrestricted) });
// The sidebar has one or two docked panes and independent floating tabs.
export const documentKinds = ['guide', 'changes', 'review', 'git', 'tool', 'summary', 'file', 'files', 'terminal', 'info'];
/** @returns {DockLayout} */
export const emptyLayout = () => ({ version: 2, view: 'collapsed', mode: 'push', tabs: [], panes: [{ id: 'main', tabs: [], selected: null, share: 1 }], floats: [], activePane: 'main' });

/**
 * Sizes stay within the viewport. While dragging, movement outside it gradually
 * slows and stops within 120 pixels of the edge.
 * @param {number} position @param {number} length @param {number} minimum @param {number} available
 * @param {boolean} dragging
 */
function fitAxis(position, length, minimum, available, dragging) {
  const size = Math.min(available, Math.max(minimum, length));
  const edge = Math.max(0, Math.min(position, available - size));
  const overflow = position - edge;
  return { size, start: dragging ? edge + overflow / (1 + Math.abs(overflow) / 120) : edge };
}

/** @param {DockRect} rect @param {{width:number,height:number}} viewport @param {boolean} dragging */
function fitFloat(rect, viewport, dragging) {
  const across = fitAxis(rect.x, rect.width, 220, viewport.width, dragging);
  const down = fitAxis(rect.y, rect.height, 140, viewport.height, dragging);
  return { x: across.start, y: down.start, width: across.size, height: down.size };
}

/** @param {DockRect} rect */
export function floatRect(rect, viewport = { width: innerWidth, height: innerHeight }) {
  return fitFloat(rect, viewport, false);
}

/** @param {DockRect} rect */
export function resistedRect(rect) {
  return fitFloat(rect, { width: innerWidth, height: innerHeight }, true);
}
/** @param {unknown} stored @returns {DockLayout} */
export function loadLayout(stored) {
  if (legacyLayout(stored) && stored.version !== 2) {
    const migrated = emptyLayout(); migrated.view = stored.view; migrated.mode = stored.mode;
    const first = migrated.panes[0];
    if (!first) return migrated;
    for (const old of stored.tabs) {
      if (!legacyTab(old) || old.kind === 'guide') continue;
      const id = `${old.kind}:${old.reference ?? ''}`;
      if (migrated.tabs.some(tab => tab.id === id)) continue;
      migrated.tabs.push({ id, kind: old.kind, reference: old.reference ?? '', scrollTop: old.scrollTop !== undefined && old.scrollTop >= 0 ? old.scrollTop : 0 });
      first.tabs.push(id); if (stored.selected === old.kind) first.selected = id;
    }
    first.selected ??= first.tabs[0] ?? null;
    if (!migrated.tabs.length) migrated.view = 'collapsed'; return migrated;
  }
  if (!layoutFields(stored) || stored.panes.length < 1 || stored.panes.length > 2) return emptyLayout();
  const remaining = new Set(stored.tabs.map(tab => tab.id));
  if (remaining.size !== stored.tabs.length || stored.tabs.some(tab => tab.scrollTop < 0)) return emptyLayout();
  const panes = new Set(stored.panes.map(pane => pane.id));
  if (panes.size !== stored.panes.length) return emptyLayout();
  for (const pane of stored.panes) {
    if (pane.share <= 0 || (pane.tabs.length && (!pane.selected || !pane.tabs.includes(pane.selected)))) return emptyLayout();
    for (const id of pane.tabs) {
      if (!remaining.delete(id)) return emptyLayout();
    }
  }
  for (const item of stored.floats) {
    if (item.rect.width <= 0 || item.rect.height <= 0 || !remaining.delete(item.tab)) return emptyLayout();
  }
  if (remaining.size > 0) return emptyLayout();
  if (!panes.has(stored.activePane) && !stored.floats.some(item => item.tab === stored.activePane)) stored.activePane = stored.panes[0]?.id ?? 'main';
  delete stored.axis;
  return stored;
}
/** @param {DockLayout} layout @param {string} id */
export const tabById = (layout, id) => layout.tabs.find(tab => tab.id === id);
/** @param {DockLayout} layout @param {string} id */
export const paneOf = (layout, id) => layout.panes.find(pane => pane.tabs.includes(id));
/** @param {DockLayout} layout @param {string} id */
export function detach(layout, id) {
  for (const pane of layout.panes) {
    const at = pane.tabs.indexOf(id); if (at < 0) continue;
    pane.tabs.splice(at, 1); if (pane.selected === id) pane.selected = pane.tabs[Math.max(0, at - 1)] ?? null;
  }
  layout.floats = layout.floats.filter(item => item.tab !== id);
}
/** @param {DockLayout} layout */
export function settle(layout) {
  if (layout.panes.length > 1) layout.panes = layout.panes.filter(pane => pane.tabs.length);
  if (!layout.panes.length) layout.panes.push({ id: 'main', tabs: [], selected: null, share: 1 });
  if (!layout.panes.some(pane => pane.id === layout.activePane) && !layout.floats.some(item => item.tab === layout.activePane)) layout.activePane = layout.panes[0]?.id ?? 'main';
}
/** @param {DockLayout} layout @param {string} id @param {string} targetId @param {number} [index] */
export function moveTab(layout, id, targetId, index) {
  const target = layout.panes.find(pane => pane.id === targetId); if (!target || !tabById(layout, id)) return;
  detach(layout, id); target.tabs.splice(Math.min(index ?? target.tabs.length, target.tabs.length), 0, id); target.selected = id;
  layout.activePane = target.id; settle(layout);
}
/** @param {DockLayout} layout @param {string} id */
export function closeTab(layout, id) {
  detach(layout, id); layout.tabs = layout.tabs.filter(tab => tab.id !== id); settle(layout);
}
/** @param {DockLayout} layout @param {string} targetId @param {'left' | 'right'} [edge] @param {string} [moveId] */
export function splitPane(layout, targetId, edge = 'right', moveId) {
  if (layout.panes.length >= 2) return undefined;
  const at = layout.panes.findIndex(pane => pane.id === targetId);
  const current = layout.panes[at];
  if (!current) return undefined;
  /** @type {DockPane} */
  const pane = { id: crypto.randomUUID(), tabs: [], selected: null, share: .5 };
  current.share = .5;
  layout.panes.splice(at + Number(edge === 'right'), 0, pane);
  layout.activePane = pane.id;
  if (moveId) moveTab(layout, moveId, pane.id); return pane;
}

/** @param {DockLayout} layout @param {string} id @param {DockTab} replacement */
export function replaceTab(layout, id, replacement) {
  const pane = paneOf(layout, id);
  if (pane) {
    pane.tabs[pane.tabs.indexOf(id)] = replacement.id;
    pane.selected = replacement.id;
    layout.activePane = pane.id;
  } else {
    const floating = layout.floats.find(item => item.tab === id);
    if (!floating) return;
    floating.tab = replacement.id;
    layout.activePane = replacement.id;
  }
  layout.tabs[layout.tabs.findIndex(tab => tab.id === id)] = replacement;
}
/** @param {DockLayout} layout @param {string} id @param {DockRect} rect */
export function floatTab(layout, id, rect) {
  const tab = tabById(layout, id); if (!tab || tab.kind === 'guide') return;
  detach(layout, id); layout.floats.push({ tab: id, rect: floatRect(rect) }); layout.activePane = id; settle(layout);
}
