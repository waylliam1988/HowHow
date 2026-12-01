import { storedValue, string } from './validation.js';
import { element } from './dom.js';

/** @param {string} encoded @param {string} token */
function quoteToken(encoded, token) {
  const value = storedValue(encoded, string);
  return value === undefined ? token : value.split('\n').map(line => '> ' + line).join('\n');
}
const pattern = /@(file|folder|session|quote)\(("(?:[^"\\]|\\.)*")\)/g;
/** @param {string} text */
export function textForSubmission(text) {
  return text.replaceAll(pattern, (token, /** @type {unknown} */ kind, /** @type {unknown} */ value) => {
    if (kind === 'quote' && typeof value === 'string') return quoteToken(value, token);
    return token;
  });
}
/** @param {HTMLElement} host */
export function referenceText(host) {
  if (!host.querySelector('[data-reference-token]')) return host.innerText.replaceAll('\r\n','\n').replace(/^\n$/, '');
  const copy = host.cloneNode(true); if (!(copy instanceof HTMLElement)) return '';
  copy.removeAttribute('id');copy.contentEditable='false';
  for(const chip of copy.querySelectorAll('[data-reference-token]'))chip.replaceWith(document.createTextNode(chip.getAttribute('data-reference-token') ?? ''));
  copy.style.cssText='position:fixed;left:-100000px;top:0;white-space:pre-wrap;width:1000px';document.body.append(copy);
  const text=copy.innerText.replaceAll('\r\n','\n').replace(/^\n$/, '');copy.remove();return text;
}
/** @param {HTMLElement} host @param {string} text */
export function renderReferenceText(host,text) {
  host.replaceChildren();let end=0;
  for(const match of text.matchAll(pattern)){
    host.append(document.createTextNode(text.slice(end,match.index)));
    const chip=element('span','howhow-reference-chip');chip.contentEditable='false';chip.dataset.referenceToken=match[0];chip.dataset.referenceKind=match[1];
    const name = storedValue(match[2] ?? null, string);
    if (name === undefined) {
      host.append(match[0]); end = match.index + match[0].length; continue;
    }
    chip.textContent=match[1]==='session'?'对话引用':match[1]==='quote'?`引用 · ${(name.trim().split(/\s*\n\s*/)[0] ?? '').slice(0,48)}`:name;
    chip.title=name;host.append(chip);end=match.index+match[0].length;
  }
  host.append(document.createTextNode(text.slice(end)));
}
/** @param {HTMLElement} host */
export function beforeCaret(host){const selection=getSelection();if(!selection?.rangeCount||!selection.isCollapsed||!selection.anchorNode||!host.contains(selection.anchorNode))return null;
  const range=selection.getRangeAt(0).cloneRange();range.selectNodeContents(host);range.setEnd(selection.anchorNode,selection.anchorOffset);
  const clone=element('div');clone.append(range.cloneContents());clone.style.cssText='white-space:pre-wrap;position:fixed;left:-100000px';document.body.append(clone);const value=referenceText(clone);clone.remove();return value;
}
/** @param {HTMLElement} host @param {number} offset */
export function placeCaret(host,offset){let remaining=offset;const range=document.createRange();
  /** @param {Node} node @returns {boolean} */
  function visit(node){for(const child of node.childNodes){if(child instanceof Text){if(remaining<=child.length){range.setStart(child,remaining);return true;}remaining-=child.length;}else if(child instanceof HTMLElement && child.dataset.referenceToken){const length=child.dataset.referenceToken.length;if(remaining<=length){range.setStartAfter(child);return true;}remaining-=length;}else if(visit(child))return true;}return false;}
  if(!visit(host)){range.selectNodeContents(host);range.collapse(false);}range.collapse(true);const selection=getSelection();selection?.removeAllRanges();selection?.addRange(range);
}
