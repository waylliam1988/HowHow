import { errorMessage } from './validation.js';
import { icon } from './icons.js';
export { icon } from './icons.js';

/** @template {keyof HTMLElementTagNameMap} K
 * @param {K} tag @param {string} [className] @param {string | number | null | undefined} [text] */
export function element(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text === null ? null : String(text);
  return node;
}

/** @param {Node | null | undefined} node @param {string | number | null | undefined} text */
export function setText(node, text) {
  if (node && node.textContent !== String(text)) node.textContent = text === undefined || text === null ? null : String(text);
}

/** @template {HTMLElement} T
 * @overload
 * @param {string} selector
 * @param {{ new(): T }} type
 * @param {ParentNode} [root]
 * @returns {T}
 */
/** @overload @param {string} selector @returns {HTMLElement} */
/** @param {string} selector @param {{ new(): HTMLElement }} [type] @param {ParentNode} [root] */
export function requiredElement(selector, type = HTMLElement, root = document) {
  const node = root.querySelector(selector);
  if (!(node instanceof type)) throw new Error(`缺少页面元素 ${selector}`);
  return node;
}

const navigationKeys = new Set(['Tab', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End']);
/** @type {(() => void) | undefined} */
let releaseAutomaticFocus;

/** @param {HTMLElement | null | undefined} node @param {FocusOptions} [options] */
export function focusWithoutRing(node, options = { preventScroll: true }) {
  if (!node) return;
  const target = node;
  releaseAutomaticFocus?.();
  const listeners = new AbortController();
  function release() {
    if (releaseAutomaticFocus !== release) return;
    listeners.abort();
    target.removeAttribute('data-howhow-automatic-focus');
    releaseAutomaticFocus = undefined;
  }
  const { signal } = listeners;
  releaseAutomaticFocus = release;
  target.setAttribute('data-howhow-automatic-focus', '');
  target.addEventListener('blur', release, { once: true, signal });
  target.addEventListener('keydown', event => {
    if (navigationKeys.has(event.key) && !event.isComposing && !event.ctrlKey && !event.altKey && !event.metaKey) release();
  }, { capture: true, signal });
  target.focus(options);
  if (!target.matches(':focus')) release();
}

/** @param {string | (() => string)} text */
export function copyButton(text, className = 'card-action') {
  const button = element('button', className);
  button.type = 'button';
  button.ariaLabel = '复制';
  button.dataset.tooltip = '复制';
  button.append(icon('copy-outline'));
  let phase = 'ready';
  /** @type {number | undefined} */
  let timer;
  button.addEventListener('click', async () => {
    if (phase !== 'ready') return; phase = 'copying';
    try {
      await navigator.clipboard.writeText(typeof text === 'function' ? text() : text);
      phase = 'copied'; button.replaceChildren(icon('check-outline'));
      button.ariaLabel = '已复制';
      button.dataset.tooltip = '已复制';
      clearTimeout(timer); timer = window.setTimeout(() => { phase = 'ready'; button.replaceChildren(icon('copy-outline')); button.ariaLabel = '复制'; button.dataset.tooltip = '复制'; }, 1000);
    } catch (error) { phase = 'ready'; button.dataset.tooltip = `复制失败：${errorMessage(error)}`; }
  });
  return button;
}
// A narrow desktop window still uses desktop pointer controls.
export function isMobileDevice() {
  return /Android|iPhone|iPad|iPod/i.test(navigator.userAgent)
    || (navigator.platform === 'MacIntel' && navigator.maxTouchPoints > 1);
}

/** @param {string | null | undefined} path */
export function displayPath(path) {
  if(!path)return '';
  const slash=String.fromCharCode(92),prefix=slash.repeat(2)+'?'+slash;
  if(path.startsWith(prefix+'UNC'+slash))return slash.repeat(2)+path.slice(prefix.length+4);
  return path.startsWith(prefix)?path.slice(prefix.length):path;
}
