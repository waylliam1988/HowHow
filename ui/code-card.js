import { element, icon, copyButton } from './dom.js';
import { languageForHint } from './highlight.js';
import { tip } from './popups.js';

/** @param {{language?: string | undefined, title?: string | undefined, status?: string, copyText: string | (() => string), wrapped: boolean, onWrap: (wrapped: boolean) => void, onTitle?: () => void}} options */
export function createCodeToolbar({ language, title, status, copyText, wrapped, onWrap, onTitle }) {
  const header = element('div', 'card-header'); header.dataset.codeBlockBanner = '';
  const heading = element('div', 'card-heading');
  heading.append(element('span', 'card-language', languageForHint(language) ? language : '代码'));
  if (title !== undefined) {
    const label = element(onTitle ? 'button' : 'span', 'card-title', title);
    if (onTitle && label instanceof HTMLButtonElement) { label.type = 'button'; label.addEventListener('click', onTitle); }
    tip(label, title); heading.append(label);
  }
  const actions = element('div', 'card-actions');
  if (status) actions.append(element('span', 'card-status', status));
  const wrap = element('button', 'card-action'); wrap.type = 'button'; wrap.ariaLabel = '自动换行';
  function show() {
    tip(wrap,wrapped ? '不换行' : '自动换行'); wrap.ariaPressed = String(wrapped);
    wrap.replaceChildren(icon(wrapped ? 'nowrap-fill' : 'wrap-fill'));
  }
  wrap.addEventListener('click', () => { wrapped = !wrapped; onWrap(wrapped); show(); });
  show(); actions.append(wrap, copyButton(copyText)); header.append(heading, actions); return header;
}
