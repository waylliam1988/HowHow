import { displayPath, element } from './dom.js';
import { tip } from './popups.js';

const localPathPrefix = /^(?:[\\/]|\.{1,2}[\\/]|[a-z]:[\\/])/i;

/** @param {string} value */
export function parseFileLink(value) {
  const fragmentIndex = value.indexOf('#');
  const encodedPath = fragmentIndex === -1 ? value : value.slice(0, fragmentIndex);
  if (!encodedPath || encodedPath.includes('?')) return;

  /** @type {string} */
  let destination;
  try {
    destination = decodeURIComponent(encodedPath);
  } catch {
    return;
  }
  if (/[\u0000-\u001f\u007f]/.test(destination)) return;
  if (!localPathPrefix.test(destination) && URL.canParse(destination)) return;

  // Read navigation markers from the original link so an escaped colon stays in the filename.
  const trailingRange = fragmentIndex === -1 ? /:(\d+)(?::\d+|-(\d+))?$/.exec(encodedPath) : null;
  const path = trailingRange ? decodeURIComponent(encodedPath.slice(0, trailingRange.index)) : destination;
  if (!path) return;
  const position = trailingRange ?? /^L(\d+)(?:-L(\d+))?$/.exec(
    fragmentIndex === -1 ? '' : value.slice(fragmentIndex + 1),
  );
  const line = Number(position?.[1]);
  const last = Number(position?.[2] ?? line);
  if (line > 0 && Number.isSafeInteger(line) && Number.isSafeInteger(last) && last >= line) {
    return last > line ? { path, line, endLine: last } : { path, line };
  }
  return { path };
}

/** @param {string} path @param {string} project */
export function projectRelativePath(path, project) {
  const destination = displayPath(path).replaceAll('\\', '/').replace(/^\/([a-z]:\/)/i, '$1');
  const root = displayPath(project).replaceAll('\\', '/').replace(/\/$/, '');
  let relative = destination;
  if (/^(?:[a-z]:|\/)/i.test(destination)) {
    const rootPrefix = root + '/';
    if (!destination.toLowerCase().startsWith(rootPrefix.toLowerCase())) throw new Error('只能打开当前项目内的文件。');
    relative = destination.slice(rootPrefix.length);
  }
  /** @type {string[]} */
  const parts = [];
  for (const part of relative.split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') {
      if (!parts.length) throw new Error('文件路径不能超出当前项目。');
      parts.pop();
    } else {
      parts.push(part);
    }
  }
  if (!parts.length || parts.some(part => /[:\u0000-\u001f]/.test(part))) throw new Error('文件路径无效。');
  return parts.join('/');
}

/** @param {HTMLElement} node @param {string} path @param {number} [line] @param {number} [endLine] */
export function openFileFrom(node, path, line, endLine) {
  const detail = endLine === undefined ? { path, line } : { path, line, endLine };
  node.dispatchEvent(new CustomEvent('howhow-open-file', { bubbles: true, detail }));
}

/** @param {string} path @param {number | undefined} [line] */
export function fileButton(path, line, className = 'details-location', label = path) {
  const button = element('button', className, label); button.type = 'button';
  tip(button, `${path}${line ? `:${line}` : ''}`);
  button.addEventListener('click', () => openFileFrom(button, path, line));
  return button;
}
