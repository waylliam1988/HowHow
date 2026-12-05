/** @typedef {{ x: number, y: number }} Point */
/** @typedef {{ label?: string, heading?: string, separator?: boolean, checked?: boolean,
 * disabled?: boolean, icon?: string, description?: string, tooltip?: string, shortcut?: string,
 * searchText?: string, searchKeys?: {title: string, path: string}, run?: (event: MouseEvent) => unknown }} MenuItem */
/** @typedef {{ point?: Point | undefined, className?: string, onClose?: () => void,
 * align?: 'start' | 'end', toggleAnchor?: boolean, search?: string, searchRank?: (keys: {title: string, path: string} | undefined, words: string[]) => number }} MenuOptions */
import { resolveShortcut } from './preferences.js';
import { element, icon, focusWithoutRing, isMobileDevice } from './dom.js';

/** @type {{ root: HTMLDivElement, anchor: HTMLElement, toggleAnchor: boolean, onClose: (() => void) | undefined } | undefined} */ let popup;
/** @type {{bubble:HTMLDivElement, observer:MutationObserver} | undefined} */ let hint;
/** @type {number | undefined} */ let hintTimer;
/** @type {{anchor: HTMLElement, open: number, close: number, node?: HTMLDivElement, place?: () => void, observer?: ResizeObserver} | undefined} */
let preview;
/** @type {HTMLElement | undefined} */ let hovered;
/** @param {KeyboardEvent} event */
const escape = event => event.key === 'Escape' && !event.isComposing && event.keyCode !== 229
  && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;

/** @param {string} value */
export function keys(value, tooltip = false) {
  const original=value;value=resolveShortcut(value);
  const root = element('span', tooltip ? 'shortcut-keys shortcut-tooltip' : 'shortcut-keys');
  root.dataset.shortcutDefault=original;
  const parts = value.split('+');
  parts.forEach((part, index) => {
    if (index) root.append(element('kbd', 'shortcut-separator', '+'));
    root.append(element('kbd', 'shortcut-key', part));
  });
  return root;
}

/** @template {HTMLElement} T @param {T} node @param {string} label */
export function tip(node, label, shortcut = '', side = 'bottom') {
  if(shortcut)node.dataset.shortcutDefault=shortcut;else delete node.dataset.shortcutDefault;
  shortcut=resolveShortcut(shortcut);
  node.dataset.tooltip = label; node.dataset.tooltipKeys = shortcut; node.dataset.tooltipSide = side;
  node.removeAttribute('title');
  if (shortcut) node.setAttribute('aria-keyshortcuts', shortcut.replaceAll('+', '+'));
  return node;
}

/** @param {string} name @param {string} label @param {string} className */
export function iconButton(name, label, className, shortcut = '') {
  const node = element('button', className); node.type = 'button'; node.ariaLabel = label;
  node.append(icon(name, 16)); return tip(node, label, shortcut);
}

export function dismissPopup(restore = false) {
  if (!popup) return;
  const current = popup; popup = undefined; current.root.remove(); current.onClose?.();
  current.anchor?.setAttribute('aria-expanded', 'false');
  if (restore && current.anchor?.isConnected) focusWithoutRing(current.anchor);
}

/** @param {HTMLElement} root @param {HTMLElement} anchor @param {Point} [point] */
function position(root, anchor, point) {
  const rect = anchor.getBoundingClientRect(); const box = root.getBoundingClientRect();
  root.style.left = `${Math.max(12, Math.min(point?.x ?? rect.left, innerWidth - box.width - 12))}px`;
  root.style.top = `${Math.max(12, Math.min(point?.y ?? rect.bottom + 4, innerHeight - box.height - 12))}px`;
}

/** @param {HTMLElement} anchor @param {MenuItem[]} items @param {MenuOptions} [options] */
export function menu(anchor, items, { point, className = '', onClose, align = 'start', toggleAnchor = false, search, searchRank } = {}) {
  dismissPopup(); hideHint();
  const root = element('div', `menu-list ${className}`);
  root.role = 'menu'; root.dataset.menuPopup = ''; root.dataset.menuMaterial = 'translucent';
  root.append(element('div', 'popup-backdrop'));
  const field = search && element('input', 'field-input menu-search');
  if (field) {
    field.type = 'search';
    field.placeholder = field.ariaLabel = search;
    root.append(field);
  }
  const viewport = element('div', 'menu-viewport'); root.append(viewport);
  const footer = searchRank ? element('div', 'menu-workspaceActions') : viewport;
  if (searchRank) root.append(footer);
  /** @type {Map<HTMLButtonElement, MenuItem>} */
  const searchable = new Map([]);
  for (const item of items) {
    if (item.separator) { const row = element('div', 'menu-separator'); row.role = 'separator'; footer.append(row); continue; }
    if (item.heading) { viewport.append(element('div', 'menu-label', item.heading)); continue; }
    const row = element('button', 'menu-item'); row.type = 'button'; row.role = item.checked === undefined ? 'menuitem' : 'menuitemradio';
    row.tabIndex = -1; row.disabled = !!item.disabled;
    if (item.checked !== undefined) row.ariaChecked = String(item.checked);
    if (item.icon) { const leading = element('span', 'menu-itemIcon'); leading.append(icon(item.icon, 14)); row.append(leading); }
    const copy = element('span', 'menu-itemLabel', item.label);
    if (item.description) copy.append(element('small', 'menu-rowPath', item.description));
    if (item.tooltip) tip(row, item.tooltip);
    row.append(copy);
    if (item.searchText || item.searchKeys) searchable.set(row, item);
    if (item.shortcut) { const trailing = keys(item.shortcut); trailing.classList.add('menu-shortcut'); row.append(trailing); }
    if (item.checked) { const check = icon('check-outline', 14); check.classList.add('menu-check'); row.append(check); }
    const host = !searchRank || searchable.has(row) ? viewport : footer;
    row.addEventListener('click', event => { dismissPopup(true); item.run?.(event); }); host.append(row);
  }
  document.body.append(root);
  if (!point && align === 'end') { const rect = anchor.getBoundingClientRect(); point = { x: rect.right - root.getBoundingClientRect().width, y: rect.bottom + 4 }; }
  position(root, anchor, point);
  popup = { root, anchor, onClose, toggleAnchor }; anchor.setAttribute('aria-expanded', 'true');
  const rows = () => [...root.querySelectorAll('button:not(:disabled):not([hidden])')].filter(row => row instanceof HTMLButtonElement);
  if (field) {
    field.addEventListener('input', () => {
      const words = normalizeSearch(field.value).trim().split(/\s+/).filter(Boolean);
      /** @type {[HTMLButtonElement, number][]} */
      const ranked = [...searchable].map(([row, item]) => [
        row, searchRank ? searchRank(item.searchKeys, words)
          : words.every(word => normalizeSearch(item.searchText).includes(word)) ? 0 : Infinity,
      ]);
      for (const [row, rank] of ranked.sort((a, b) => a[1] - b[1])) {
        row.hidden = !Number.isFinite(rank);
        if (searchRank) viewport.append(row);
      }
    });
    field.addEventListener('keydown', event => {
      if (event.isComposing || event.keyCode === 229 || event.key !== 'Enter') return;
      event.preventDefault();
      rows().find(row => searchable.has(row))?.click();
    });
  }
  root.addEventListener('keydown', event => {
    if (event.isComposing || event.keyCode === 229 || event.ctrlKey || event.altKey || event.metaKey) return;
    if (event.target === field && !['ArrowDown', 'ArrowUp', 'Tab'].includes(event.key)) return;
    const list = rows(); const at = list.findIndex(row => row === document.activeElement);
    if (['ArrowDown', 'ArrowUp', 'Home', 'End', 'Tab'].includes(event.key)) {
      event.preventDefault();
      if (event.key === 'Tab') { dismissPopup(true); return; }
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? list.length - 1 : at < 0 && event.key === 'ArrowUp' ? list.length - 1 : (at + (event.key === 'ArrowDown' ? 1 : -1) + list.length) % list.length;
      list[next]?.focus();
    } else if (event.key.length === 1 && event.key !== ' ') {
      const next = [...list.slice(at + 1), ...list.slice(0, at + 1)].find(row => row.textContent.trim().toLowerCase().startsWith(event.key.toLowerCase()));
      if (next) { event.preventDefault(); next.focus(); }
    }
  });
  focusWithoutRing((!isMobileDevice() && field) || rows()[0]); return root;
}

/** @param {string} [text] */
export function normalizeSearch(text = '') {
  return text.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
}

function hidePreview() {
  if (!preview) return;
  clearTimeout(preview.open);
  clearTimeout(preview.close);
  preview.observer?.disconnect();
  preview.node?.remove();
  preview = undefined;
}

function dismissPreview() {
  const card = preview?.node;
  if (!preview || !card?.hasAttribute('data-hover-diff') || matchMedia('(prefers-reduced-motion: reduce)').matches) {
    hidePreview();
    return;
  }
  if (card.hasAttribute('data-closing')) return;
  clearTimeout(preview.close);
  card.toggleAttribute('data-closing', true);
  preview.close = window.setTimeout(hidePreview, 100);
}

/** @param {HTMLElement} card @param {HTMLElement} anchor @param {HTMLElement} widthAnchor */
function placeDiffPreview(card, anchor, widthAnchor) {
  const trigger = anchor.getBoundingClientRect();
  if (!anchor.isConnected || anchor.closest('[hidden], [inert]') || trigger.bottom <= 0 || trigger.top >= innerHeight) {
    hidePreview();
    return;
  }
  const bounds = widthAnchor.getBoundingClientRect();
  const viewportMargin = 8;
  const inset = 24;
  const maxHeight = 420;
  const width = Math.max(0, Math.min(bounds.width - 2 * inset, innerWidth - 2 * viewportMargin));
  const clearance = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--howhow-frame-top-clearance'));
  const topMargin = Number.isNaN(clearance) ? viewportMargin : Math.max(viewportMargin,
    Math.min((document.documentElement.hasAttribute('data-fullscreen') ? 0 : clearance) + 20, trigger.bottom + viewportMargin));
  const belowTop = Math.max(topMargin, trigger.bottom + viewportMargin);
  const above = Math.max(0, trigger.top - viewportMargin - topMargin);
  const below = Math.max(0, innerHeight - belowTop - viewportMargin);
  const onTop = above >= Math.min(maxHeight, below);
  card.style.width = `${width}px`;
  card.style.maxHeight = `${Math.min(maxHeight, onTop ? above : below)}px`;
  card.style.left = `${Math.max(viewportMargin, Math.min(bounds.left + inset, innerWidth - width - viewportMargin))}px`;
  card.style.top = `${onTop ? Math.max(topMargin, trigger.top - card.offsetHeight - viewportMargin) : belowTop}px`;
}

/** @param {HTMLElement} row @param {HTMLElement} title */
export function marquee(row, title) {
  title.classList.add('marquee-text');
  const text = element('span', 'marquee-travel', title.textContent); title.replaceChildren(text);
  row.addEventListener('pointerenter', event => {
    if (event.pointerType === 'touch') return;
    const distance = title.scrollWidth - title.clientWidth;
    if (distance <= 8) return;
    title.style.setProperty('--title-shift', `${-distance}px`);
    title.style.setProperty('--title-duration', `${Math.round(distance / .03)}ms`);
    title.dataset.marquee = 'moving';
  });
  text.addEventListener('animationend', event => {
    if (event.animationName === 'session-title-scroll' && title.dataset.marquee === 'moving') {
      title.dataset.marquee = 'finished';
    }
  });
  row.addEventListener('pointerleave', () => { if (!row.classList.contains('workspace-menuOpen')) delete title.dataset.marquee; });
  return text;
}

function hideHint() {
  clearTimeout(hintTimer);
  hint?.observer.disconnect();
  hint?.bubble.remove();
  hint = undefined;
}

/** @param {HTMLElement} anchor */
function showHint(anchor) {
  const bubble = element('div', 'tooltip-bubble');
  const label = element('span', 'tooltip-label', anchor.dataset.tooltip);
  const side = anchor.dataset.tooltipSide ?? 'bottom';
  bubble.role = 'tooltip';
  bubble.dataset.side = side;
  bubble.append(label);
  if (anchor.dataset.tooltipKeys) {
    bubble.dataset.hasShortcut = '';
    bubble.append(keys(anchor.dataset.tooltipKeys, true));
  }

  const anchorBounds = anchor.getBoundingClientRect();
  let x = anchorBounds.x + anchorBounds.width / 2;
  let y = anchorBounds.bottom + 8;
  if (side === 'top') y = anchorBounds.top - 8;
  else if (side === 'right') {
    x = anchorBounds.right + 10;
    y = anchorBounds.y + anchorBounds.height / 2;
  }
  bubble.style.left = `${x}px`;
  bubble.style.top = `${y}px`;
  document.body.append(bubble);
  const bounds = bubble.getBoundingClientRect();
  const margin = 12;
  const left = Math.max(margin, Math.min(bounds.left, innerWidth - margin - bounds.width));
  const top = Math.min(bounds.top, innerHeight - margin - bounds.height);
  bubble.style.left = `${x + left - bounds.left}px`;
  bubble.style.top = `${y + top - bounds.top}px`;

  const observer = new MutationObserver(() => { label.textContent = anchor.dataset.tooltip ?? ''; });
  observer.observe(anchor, {attributeFilter: ['data-tooltip']});
  hint = { bubble, observer };
}

/** @param {HTMLElement} anchor @param {() => Node} content @param {{widthAnchor?:HTMLElement}} [options] */
export function hoverCard(anchor, content, { widthAnchor } = {}) {
  anchor.addEventListener('pointerenter', event => {
    if (event.pointerType === 'touch') return;
    if (preview?.anchor === anchor && preview.node) {
      clearTimeout(preview.close);
      preview.node.removeAttribute('data-closing');
      return;
    }
    hidePreview();
    const open = window.setTimeout(() => {
      if (preview?.anchor !== anchor || !anchor.isConnected || popup || document.querySelector('dialog[open]')) return hidePreview();
      const card = element('div');
      card.dataset.hoverCard = '';
      if (widthAnchor) card.dataset.hoverDiff = '';
      card.append(content());
      document.body.append(card);
      preview.node = card;
      if (widthAnchor) {
        const place = () => placeDiffPreview(card, anchor, widthAnchor);
        preview.place = place;
        preview.observer = new ResizeObserver(place);
        preview.observer.observe(card);
        preview.observer.observe(widthAnchor);
        place();
      } else {
        const trigger = anchor.getBoundingClientRect();
        const { width, height } = card.getBoundingClientRect();
        card.style.left = `${Math.max(8, Math.min(trigger.right + 8, innerWidth - width - 8))}px`;
        card.style.top = `${Math.max(8, Math.min(trigger.top, innerHeight - height - 8))}px`;
      }
      card.addEventListener('pointerenter', () => clearTimeout(preview?.close));
      card.addEventListener('pointerleave', widthAnchor ? dismissPreview : hidePreview);
    }, widthAnchor ? 500 : 800);
    preview = { anchor, open, close: 0 };
  });
  anchor.addEventListener('pointerleave', () => {
    if (preview?.anchor !== anchor) return;
    clearTimeout(preview.open);
    preview.close = window.setTimeout(widthAnchor ? dismissPreview : hidePreview, 180);
  });
  if (widthAnchor) anchor.addEventListener('click', () => { if (preview?.anchor === anchor) dismissPreview(); });
}

export function installPopups() {
  document.addEventListener('pointerdown', event => {
    document.documentElement.dataset.inputModality = 'pointer'; hideHint();
    if (preview?.place) {
      if (!(event.target instanceof Node && preview.node?.contains(event.target))) dismissPreview();
    } else hidePreview();
    if (popup && !(event.target instanceof Node && (popup.root.contains(event.target)
      || (popup.toggleAnchor && popup.anchor.contains(event.target))))) dismissPopup();
  }, true);
  document.addEventListener('keydown', event => {
    if (['Tab', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.key)) document.documentElement.dataset.inputModality = 'keyboard';
    if (escape(event) && popup) { event.preventDefault(); event.stopPropagation(); if (!event.repeat) dismissPopup(true); }
    if (escape(event) && preview?.place) dismissPreview();
    hideHint();
  }, true);
  /** @param {Element | null} anchor */
  const show = anchor => {
    hideHint(); hovered = anchor instanceof HTMLElement ? anchor : undefined;
    if (!(anchor instanceof HTMLElement) || anchor.matches(':disabled') || popup) return;
    hintTimer = setTimeout(() => {
      if (hovered === anchor && anchor.isConnected) showHint(anchor);
    }, 500);
  };
  document.addEventListener('pointerover', event => { const node = event.target instanceof Element ? event.target.closest('[data-tooltip]') : null; if (node !== hovered) show(node); });
  document.addEventListener('pointerout', event => { if (hovered && !(event.relatedTarget instanceof Node && hovered.contains(event.relatedTarget))) { hovered = undefined; hideHint(); } });
  document.addEventListener('focusin', event => { if (document.documentElement.dataset.inputModality === 'keyboard') show(event.target instanceof Element ? event.target.closest('[data-tooltip]') : null); });
  document.addEventListener('focusout', hideHint);
  window.addEventListener('resize', () => { dismissPopup(); hideHint(); preview?.place?.(); });
  document.addEventListener('scroll', event => {
    if (!(event.target instanceof Node && popup?.root.contains(event.target))) {
      hideHint();
      if (preview?.node && !(event.target instanceof Node && preview.place && preview.node.contains(event.target))) {
        if (preview.place) preview.place();
        else hidePreview();
      }
    }
  }, true);
}
