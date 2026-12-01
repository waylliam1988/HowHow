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
    surface = element('div', 'surface-surface text-selection-actions'); surface.role = 'toolbar'; surface.ariaLabel = '所选文本';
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
  function position(){
    const selection = getSelection();
    if (!surface || !source || !selection?.rangeCount || !available()) return dismiss();
    const range=selection.getRangeAt(0);const owner=source.getBoundingClientRect();
    const scroller=source.closest('#scroller,.right-document,.output-page')??source;const clip=scroller.getBoundingClientRect();
    const composer=document.querySelector('#composer-seat')?.getBoundingClientRect();
    const left=Math.max(8,clip.left,owner.left),right=Math.min(innerWidth-8,clip.right,owner.right);
    const top=Math.max(8,clip.top),bottom=Math.min(innerHeight-8,clip.bottom,source.closest('#timeline')&&composer?composer.top-8:innerHeight-8);
    const rects=[...range.getClientRects()].filter(rect=>rect.bottom>top&&rect.top<bottom&&rect.right>left&&rect.left<right);
    const rect = rects[0];
    if (!rect) { surface.hidden = true; return; }
    surface.hidden = false;
    const bounds = surface.getBoundingClientRect();
    if(right-left<bounds.width||bottom-top<bounds.height){surface.hidden=true;return;}
    surface.style.left=`${Math.max(left,Math.min(rect.left,right-bounds.width))}px`;
    const above=rect.top-bounds.height-8;surface.style.top=`${Math.max(top,Math.min(above>=top?above:rect.bottom+8,bottom-bounds.height))}px`;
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
