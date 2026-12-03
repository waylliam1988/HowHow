import { element, copyButton, requiredElement } from './dom.js';
import { tip } from './popups.js';
import { selectedText } from './copy-tex.js';

/** @param {{quote: (value: string) => void, notify: (value: string) => void}} options */
export function installTextActions({ quote, notify }) {
  /** @type {HTMLDivElement | undefined} */ let surface;
  /** @type {string | undefined} */ let selected;
  /** @type {Element | undefined} */ let source;
  function dismiss() { surface?.remove(); surface = undefined; selected = undefined; source = undefined; }
  function available() {
    return source?.isConnected && source.getClientRects().length && getSelection()?.toString() === selected;
  }
  function show() {
    if (document.querySelector('dialog[open]')) return dismiss();
    const selection = getSelection();
    if (!selection?.rangeCount || selection.isCollapsed) return dismiss();
    const range = selection.getRangeAt(0);
    const start = range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement;
    const owner = start?.closest('[data-text-interaction-source]');
    if (!owner || !owner.contains(range.endContainer) || owner.closest('[hidden], [inert]')) return dismiss();
    if (start?.closest('[data-code-block-banner],button,a')) return dismiss();
    const value = selection.toString(); if (!value.trim()) return dismiss();
    if (surface && value === selected && owner === source) return position();
    dismiss(); selected = value; source = owner;
    surface = element('div', 'text-selection-actions'); surface.role = 'toolbar'; surface.ariaLabel = '所选文本';
    const copy = copyButton(() => source && available() ? selectedText(source) : '', 'button-button button-ghost button-sm');
    const insert = element('button', 'button-button button-ghost button-sm', '引用'); insert.type = 'button'; tip(insert, '引用到草稿');
    insert.addEventListener('click', () => {
      if (source && available()) { const text = selectedText(source); dismiss(); quote(text); }
      else { dismiss(); notify('选区已变化，请重新选择文本。'); }
    });
    surface.addEventListener('pointerdown', event => event.preventDefault());
    surface.append(copy, insert); document.body.append(surface);
    position();
  }
  function position() {
    const selection = getSelection();
    if (!surface || !source || !selection?.rangeCount || !available()) return dismiss();
    const gap = 8;
    const owner = source.getBoundingClientRect();
    const scroller = source.closest('#scroller,.file-document-scroll,.output-page') ?? source;
    const clip = scroller.getBoundingClientRect();
    const composer = source.closest('#timeline') ? document.querySelector('#composer-seat')?.getBoundingClientRect() : undefined;
    const left = Math.max(gap, clip.left, owner.left);
    const right = Math.min(innerWidth - gap, clip.right, owner.right);
    const top = Math.max(gap, clip.top);
    const bottom = Math.min(innerHeight - gap, clip.bottom, composer ? composer.top - gap : Infinity);
    const rect = [...selection.getRangeAt(0).getClientRects()].find(rect =>
      rect.width > 0 && rect.height > 0 && rect.bottom > top && rect.top < bottom && rect.right > left && rect.left < right);
    if (!rect) { surface.hidden = true; return; }
    surface.hidden = false;
    const { width, height } = surface.getBoundingClientRect();
    if (right - left < width || bottom - top < height) { surface.hidden = true; return; }
    const center = (Math.max(left, rect.left) + Math.min(right, rect.right)) / 2;
    const above = rect.top - height - gap;
    surface.style.left = `${Math.max(left, Math.min(center - width / 2, right - width))}px`;
    surface.style.top = `${Math.max(top, Math.min(above >= top ? above : rect.bottom + gap, bottom - height))}px`;
  }

  document.addEventListener('pointerup', event => { if (!(event.target instanceof Node && surface?.contains(event.target))) setTimeout(show, 0); });
  document.addEventListener('keyup', event => { if (event.shiftKey) show(); });
  document.addEventListener('selectionchange', () => { if (surface && !available()) dismiss(); });
  document.addEventListener('pointerdown', event => { if (!(event.target instanceof Node && surface?.contains(event.target))) dismiss(); });
  document.addEventListener('keydown', event => { if (event.key === 'Escape') dismiss(); });
  document.addEventListener('scroll', position, true);
  window.addEventListener('resize', position);
  new ResizeObserver(position).observe(requiredElement('#composer-seat'));
}
