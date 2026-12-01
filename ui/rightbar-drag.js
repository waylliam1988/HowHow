/** @typedef {import('./dock.js').DockLayout} DockLayout */
/** @typedef {import('./dock.js').DockPane} DockPane */
/** @typedef {import('./dock.js').DockRect} DockRect */
/** @typedef {{kind:'strip', paneId:string, index:number, node:HTMLElement} | {kind:'pane', paneId:string, edge:'left'|'right'|'center', node:HTMLElement}} DockTarget */
/** @typedef {{tabId:string, mode:'tab'|'float-move'|'float-resize', source:HTMLElement, rect?: DockRect}} DragStart */
/** @typedef {DragStart & {kind:'armed'|'dragging', pointerId:number, x:number, y:number, sessionId:string,
 * saved: DockRect | undefined, preview?: DockRect, target?: DockTarget | undefined}} DragGesture */
/** @typedef {{grid: HTMLElement, getSessionId:()=>string|undefined, getLayout:()=>DockLayout,
 * sectionFor:(id:string)=>HTMLElement|undefined, bringToFront:(id:string)=>void,
 * titleFor:(id:string)=>string, splitAllowed:(pane:DockPane)=>boolean, draw:()=>void,
 * commitDrop:(gesture:DragGesture, event:PointerEvent)=>void}} DragOptions */
import { element, icon } from './dom.js';
import { floatRect, resistedRect } from './dock.js';

/** @param {DragOptions} options */
export function createRightbarDrag({ grid, getSessionId, getLayout, sectionFor, bringToFront, titleFor, splitAllowed, draw, commitDrop }) {
  /** @type {{kind:'idle'} | DragGesture} */ let gesture = { kind: 'idle' };
  /** @type {{id:string, until:number} | undefined} */ let suppressedClick;
  /** @type {HTMLDivElement[]} */
  let hints = [];
  /** @type {DockTarget | undefined} */
  let shownHint;
  /** @type {HTMLDivElement | undefined} */
  let ghost;
  function clearDrag() {
    showHints(undefined);
    ghost?.remove();
    ghost = undefined;
    grid.querySelectorAll('.dock-tabDragging,.dock-slotCaret').forEach(node => node.classList.remove('dock-tabDragging', 'dock-slotCaret'));
  }

  /** @param {HTMLElement} strip @param {string} id */
  function otherTabs(strip, id) {
    return [...strip.querySelectorAll('[data-dock-tab]')]
      .filter(chip => chip.getAttribute('data-dock-tab') !== id);
  }
  /** @param {PointerEvent} event @param {DragStart} next */
  function arm(event, next) {
    const sessionId = getSessionId();
    if (!sessionId || !(event.currentTarget instanceof HTMLElement) || event.button !== 0 || gesture.kind !== 'idle') return;
    event.preventDefault(); event.stopPropagation(); event.currentTarget.setPointerCapture(event.pointerId);
    bringToFront(next.tabId);
    gesture = { kind: 'armed', ...next, pointerId: event.pointerId, x: event.clientX, y: event.clientY, sessionId, saved: next.rect ? { ...next.rect } : undefined };
  }
  /** @param {number} x @param {number} y @param {string} id @returns {DockTarget | undefined} */
  function targetAt(x, y, id) {
    const dragged = sectionFor(id);
    const hit = dragged?.dataset.dockFloat
      ? document.elementsFromPoint(x, y).find(node => !dragged.contains(node))
      : document.elementFromPoint(x, y);
    const strip = hit?.closest('[data-dock-strip-tabs]');
    if (strip instanceof HTMLElement && strip.dataset.dockStripTabs) {
      const chips = otherTabs(strip, id);
      const index = chips.findIndex(chip => {
        const rect = chip.getBoundingClientRect();
        return x < (rect.left + rect.right) / 2;
      });
      return { kind: 'strip', paneId: strip.dataset.dockStripTabs, index: index < 0 ? chips.length : index, node: strip };
    }
    const body = hit?.closest('[data-dock-pane-body]');
    const section = body?.closest('[data-dock-pane]'); if (!(section instanceof HTMLElement) || !(body instanceof HTMLElement)) return undefined;
    const pane = getLayout().panes.find(pane => pane.id === section.dataset.dockPane); if (!pane) return undefined;
    const rect = body.getBoundingClientRect();
    const horizontal = (x - rect.left) / rect.width;
    const canSplit = pane.tabs.some(tab => tab !== id) && splitAllowed(pane);
    const edge = canSplit ? horizontal < 0.5 ? 'left' : 'right' : 'center';
    return { kind: 'pane', paneId: pane.id, edge, node: body };
  }
  /** @param {DockTarget | undefined} target */
  function showHints(target) {
    if (target?.node === shownHint?.node && target?.kind === shownHint?.kind) {
      if (target?.kind === 'strip' && shownHint?.kind === 'strip' && target.index === shownHint.index) return;
      if (target?.kind === 'pane' && shownHint?.kind === 'pane' && (target.edge === 'center') === (shownHint.edge === 'center')) {
        for (const hint of hints) {
          if (hint.dataset.dockZone) hint.toggleAttribute('data-dock-drop-active', hint.dataset.dockZone === target.edge);
        }
        shownHint = target;
        return;
      }
    }
    for (const node of hints) node.remove();
    hints = [];
    shownHint = target;
    if (!target) return;
    if (target.kind === 'strip' && gesture.kind !== 'idle') {
      const chips = otherTabs(target.node, gesture.tabId);
      const caret = element('div', 'dock-slot dock-slotCaret');
      target.node.insertBefore(caret, chips[target.index] ?? null);
      hints.push(caret);
      return;
    }
    if (target.kind !== 'pane') return;
    const body = target.node;
    const scrim = element('div', 'dock-dockScrim'); body.append(scrim); hints.push(scrim);
    const labels = { left: '左分栏', right: '右分栏', center: '移到这里' };
    const zones = target.edge === 'center' ? /** @type {const} */ (['center']) : /** @type {const} */ (['left', 'right']);
    for (const zone of zones) {
      const hint = element('div', 'dock-dockHint');
      hint.dataset.dockZone = zone;
      hint.toggleAttribute('data-dock-drop-active', zone === target.edge);
      const card = element('div', 'dock-dockHintCard');
      const glyph = icon(`dock-zone-${zone}`, 20);
      card.append(glyph, element('span', 'dock-dockHintLabel', labels[zone]));
      hint.append(card);
      body.append(hint);
      hints.push(hint);
    }
  }
  window.addEventListener('pointermove', event => {
    if (gesture.kind === 'idle' || event.pointerId !== gesture.pointerId || getSessionId() !== gesture.sessionId) return;
    const dx = event.clientX - gesture.x; const dy = event.clientY - gesture.y;
    if (gesture.kind === 'armed') { if (Math.abs(dx) < 4 && Math.abs(dy) < 4) return; gesture.kind = 'dragging'; if (gesture.mode === 'tab') { gesture.source.classList.add('dock-tabDragging'); ghost = element('div', 'dock-tab howhow-dragGhost', titleFor(gesture.tabId)); document.body.append(ghost); } }
    if (gesture.mode === 'tab' && ghost) { ghost.style.left = `${event.clientX + 12}px`; ghost.style.top = `${event.clientY + 12}px`; }
    else if (gesture.saved) {
      const rect = gesture.mode === 'float-resize' ? { ...gesture.saved, width: Math.max(220, gesture.saved.width + dx), height: Math.max(140, gesture.saved.height + dy) } : { ...gesture.saved, x: gesture.saved.x + dx, y: gesture.saved.y + dy };
      gesture.preview = floatRect(rect); const section = sectionFor(gesture.tabId);
      if (!(section instanceof HTMLElement)) return;
      for (const [name, value] of Object.entries(resistedRect(rect))) section.style.setProperty(`--howhow-dock-float-${name}`, `${value}px`);
    }
    if (gesture.mode !== 'float-resize') { gesture.target = targetAt(event.clientX, event.clientY, gesture.tabId); showHints(gesture.target); }
  });
  /** @param {PointerEvent} event */
  function finish(event) {
    if (gesture.kind === 'idle' || event.pointerId !== gesture.pointerId) return;
    const current = gesture; gesture = { kind: 'idle' }; clearDrag(); if (current.kind !== 'dragging') return;
    suppressedClick = { id: current.tabId, until: performance.now() + 150 };
    if (event.type === 'pointercancel' || getSessionId() !== current.sessionId) { draw(); return; }
    commitDrop(current, event);
  }
  window.addEventListener('pointerup', finish); window.addEventListener('pointercancel', finish);
  function reset() {
    gesture = { kind: 'idle' };
    clearDrag();
  }
  function cancel() {
    if (gesture.kind === 'idle') return false;
    reset();
    draw();
    return true;
  }
  return {
    arm, reset, cancel,
    /** @param {string} id */
    suppressesClick(id) { return suppressedClick?.id === id && performance.now() < suppressedClick.until; },
  };
}
