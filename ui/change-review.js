import { request } from './api.js';
import { renderDiffCard } from './changes.js';
import * as wire from './contracts.js';
import { element, icon } from './dom.js';
import { systemFileActions } from './file-browser.js';
import { openFileFrom } from './file-links.js';
import { menu, tip } from './popups.js';
import { uiStorage } from './ui-state.js';
import { boolean, errorMessage, optional, shape, storedValue, string } from './validation.js';

/** @typedef {import('../types/contracts.js').Changes} Changes */
const preferences = shape({ file: optional(string), split: boolean, wrap: boolean });

/** @param {{sessionId:string, runId:string, notify:(message:string)=>void, ready:()=>void}} options */
export function createChangeReview({ sessionId, runId, notify, ready }) {
  const key = `howhow.review.${sessionId}.${runId}`;
  const view = storedValue(uiStorage.getItem(key), preferences) ?? { file: undefined, split: true, wrap: false };
  const root = element('div', 'change-review');
  const header = element('div', 'change-review-toolbar');
  const body = element('div', 'change-review-body');
  const picker = element('button', 'change-review-picker');
  picker.type = 'button'; picker.ariaLabel = '选择审阅文件'; picker.ariaHasPopup = 'menu';
  const name = element('span', 'change-review-path');
  picker.append(name, icon('chevron-down-outline', 12));
  const counts = element('span', 'change-review-counts');
  const actions = element('div', 'change-review-actions');
  /** @param {string} glyph @param {string} label */
  function action(glyph, label) {
    const button = element('button', 'card-action');
    button.type = 'button'; button.ariaLabel = label;
    button.append(icon(glyph, 16)); tip(button, label);
    actions.append(button);
    return button;
  }
  const split = action('dock-split', '并排比较');
  const wrap = action('wrap-lines-outline', '自动换行');
  const preview = action('inspect-outline', '在侧边栏打开完整文件');
  const native = action('folder-open-outline', '在应用中打开');
  header.append(picker, counts, actions);
  root.append(header, body);
  header.hidden = true;

  /** @type {Changes | undefined} */ let changes;
  /** @type {AbortController | undefined} */ let pending;
  /** @type {ReturnType<typeof renderDiffCard> | undefined} */ let comparison;
  const currentFile = () => changes?.files.find(file => file.path === view.file) ?? changes?.files[0];
  function save() { uiStorage.setItem(key, JSON.stringify(view)); }
  function updateComparison() {
    const file = currentFile();
    const canSplit = !!file?.added && !!file.removed;
    split.ariaPressed = String(view.split);
    wrap.ariaPressed = String(view.wrap);
    comparison?.setDiffView(canSplit && view.split, view.wrap);
  }

  function render() {
    const file = currentFile();
    header.hidden = !file;
    body.replaceChildren();
    comparison = undefined;
    if (!file) { body.append(element('p', 'detail-metadata', '本轮没有可审阅的文件改动。')); return; }
    const parts = file.path.split(/[\\/]/);
    name.replaceChildren(element('span', 'change-review-directory', parts.length > 1 ? parts.slice(0, -1).join('/') + '/' : ''),
      element('span', 'change-review-filename', parts.at(-1) ?? file.path));
    counts.replaceChildren(element('span', 'row-diffAdded', `+${file.added}`), element('span', 'row-diffRemoved', `−${file.removed}`));
    tip(picker, file.path);
    const created = /^new file mode /m.test(file.diff);
    const deleted = /^deleted file mode /m.test(file.diff);
    preview.disabled = deleted;
    native.disabled = deleted;
    const notice = file.confirmation === 'unknown' ? '文件工具结果尚未确认，暂无可用的对比。'
      : file.eligibility === 'externally_modified' ? '此对比包含外部修改。'
      : created ? '本轮新建' : deleted ? '本轮删除' : !file.diff ? '修改前后的内容相同。' : '';
    if (notice) body.append(element('p', 'detail-metadata', notice));
    comparison = file.added || file.removed ? renderDiffCard(file, {
      toolbar: false, review: true, rowLimit: 5000, maxLines: Infinity, sideBySide: !!file.added && !!file.removed && view.split, wrapLines: view.wrap,
    }) : undefined;
    if (comparison) body.append(comparison);
    updateComparison();
  }

  async function refresh() {
    pending?.abort();
    const controller = new AbortController();
    pending = controller;
    if (!changes) body.replaceChildren(element('p', 'detail-metadata', '正在读取改动…'));
    root.ariaBusy = 'true';
    try {
      const result = await request(wire.changes, `/api/runs/${runId}/changes`, { signal: controller.signal });
      if (controller.signal.aborted) return;
      changes = result;
      render();
      ready();
    } catch (error) {
      if (controller.signal.aborted) return;
      const retry = element('button', 'button-button button-outline button-sm', '重试');
      retry.type = 'button'; retry.addEventListener('click', () => { void refresh(); });
      body.replaceChildren(element('p', 'detail-metadata', `无法读取改动：${errorMessage(error)}`), retry);
    } finally {
      if (pending === controller) { pending = undefined; root.ariaBusy = 'false'; }
    }
  }

  /** @param {string} path */
  function selectReviewFile(path) {
    if (changes && !changes.files.some(file => file.path === path)) return;
    if (view.file === path) return;
    view.file = path;
    save();
    if (changes) { body.scrollTop = 0; render(); }
  }

  picker.addEventListener('click', () => {
    if (!changes) return;
    const active = currentFile();
    menu(picker, changes.files.map(file => ({
      label: `${file.path}   +${file.added} −${file.removed}`,
      checked: file === active,
      run: () => selectReviewFile(file.path),
    })), { toggleAnchor: true, className: 'change-review-menu' });
  });
  split.addEventListener('click', () => { view.split = !view.split; save(); updateComparison(); });
  wrap.addEventListener('click', () => { view.wrap = !view.wrap; save(); updateComparison(); });
  preview.addEventListener('click', () => { const file = currentFile(); if (file) openFileFrom(preview, file.path); });
  native.addEventListener('click', async () => {
    const file = currentFile();
    if (!file) return;
    native.disabled = true;
    try { await systemFileActions(sessionId, file.path, notify)[0]?.run(); }
    finally { if (currentFile() === file) native.disabled = false; }
  });

  return {
    root, scrollElement: body, selectReviewFile, refresh,
    /** @param {boolean} shown */
    visible(shown) { if (shown && !changes && !pending) void refresh(); },
    dispose() { pending?.abort(); },
  };
}
