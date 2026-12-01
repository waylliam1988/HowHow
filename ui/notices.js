/** @typedef {{ message: string, toast: HTMLDivElement, row?: HTMLDivElement, timer: number,
 * updateActions: () => void, persistent: boolean, anchor: HTMLElement | undefined }} Notice */
/** @typedef {{ key?: string, hold?: number, tone?: 'success' | 'warning', persistent?: boolean,
 * anchor?: HTMLElement, actions?: {label: string, run: () => unknown, prefix?: string, when?: () => boolean}[] }} NoticeOptions */
import { errorMessage } from './validation.js';
import { element, icon, requiredElement } from './dom.js';
import { tip } from './popups.js';

// Keep an error available at the composer after its transient notice fades.
/** @param {HTMLElement} host */
export function createNotices(host) {
  /** @type {Map<string, Notice>} */
  const records = new Map([]);
  host.role = 'region'; host.ariaLabel = '通知记录'; host.setAttribute('aria-live', 'off');
  const stack = element('div', 'toast-stack');
  document.body.append(stack);
  function draw() {
    host.hidden = ![...records.values()].some(record => record.persistent);
    const wanted = new Set([...records.values()].flatMap(record => record.row ? [record.row] : []));
    for (const node of [...host.children]) if (!(node instanceof HTMLDivElement) || !wanted.has(node)) node.remove();
    for (const [key, record] of records) {
      if (!record.persistent) continue;
      if (record.row) { if (record.row.parentNode !== host) host.append(record.row); continue; }
      const row = element('div', 'notice-row');
      const text = element('span', 'notice-text', record.message);
      const close = element('button', 'quiet'); close.append(icon('close-outline', 14)); close.type = 'button'; close.ariaLabel = '关闭通知'; tip(close, '关闭通知');
      close.addEventListener('click', () => {
        const focused = document.activeElement === close;
        clearTimeout(record.timer); record.toast.remove(); records.delete(key); draw();
        if (focused) (host.querySelector('button') ?? requiredElement('#draft'))?.focus({ preventScroll: true });
      });
      row.append(text, close); record.row = row; host.append(row);
    }
  }
  /** @param {string} [message] @param {NoticeOptions} [options] */
  function notify(message, options = {}) {
    if (!message) {
      for (const record of records.values()) { clearTimeout(record.timer); record.toast.remove(); }
      records.clear(); draw(); return;
    }
    const key = options.key ?? message;
    if (records.has(key)) return;
    while (records.size >= 8) {
      const first = records.entries().next();
      if (first.done) break;
      const [old, record] = first.value;
      clearTimeout(record.timer); record.toast.remove(); records.delete(old);
    }
    const toast = element('div', 'toast-toast');
    toast.role = 'alert';
    const hold = options.hold ?? 3000; toast.style.setProperty('--howhow-notice-hold', `${hold}ms`);
    if (options.tone === 'success' || options.tone === 'warning') {
      const success = options.tone === 'success';
      const glyph = element('span', success ? 'toast-icon toast-success' : 'toast-icon');
      glyph.append(icon(success ? 'check-circle-outline' : 'warning-outline', 16));
      toast.append(glyph);
    }
    const text = element('span', 'toast-text', message);
    toast.append(text);
    /** @type {{ inline: HTMLSpanElement, when: () => boolean }[]} */
    const conditionalActions = [];
    for (const action of options.actions ?? []) {
      const button = element('button', 'toast-action', action.label);
      button.type = 'button';
      button.addEventListener('click', async () => {
        notify.dismiss(key);
        try { await action.run(); } catch (error) { notify(errorMessage(error)); }
      });
      const inline = element('span');
      inline.append(action.prefix ?? '', button);
      if (action.when) conditionalActions.push({ inline, when: action.when });
      text.append(inline);
    }
    const updateActions = () => {
      for (const { inline, when } of conditionalActions) {
        if (when()) {
          if (!inline.isConnected) text.append(inline);
        } else inline.remove();
      }
    };
    if (options.anchor) {
      const rect = options.anchor.getBoundingClientRect();
      toast.style.left = `${rect.left + rect.width / 2}px`;
      document.body.append(toast);
    } else stack.append(toast);
    const timer = setTimeout(() => { toast.remove(); if (options.persistent === false) { records.delete(key); draw(); } }, hold + 1000);
    records.set(key, { message, toast, timer, updateActions, anchor: options.anchor, persistent: options.persistent !== false });
    updateActions();
    draw();
  }
  window.addEventListener('resize', () => {
    for (const { anchor, toast } of records.values()) {
      if (!anchor || !toast.isConnected) continue;
      const rect = anchor.getBoundingClientRect();
      toast.style.left = `${rect.left + rect.width / 2}px`;
    }
  });
  notify.updateActions = () => { for (const record of records.values()) record.updateActions(); };
  /** @param {string} key */
  notify.dismiss = key => {
    const record = records.get(key); if (!record) return;
    clearTimeout(record.timer); record.toast.remove(); records.delete(key); draw();
  };
  return notify;
}
