/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('./rightbar.js').FileNavigator} FileNavigator */
/** @typedef {{path:string,line:number}|{path:string,offset:number,limit?:number}} PageRequest */
/** @typedef {{openFile:(path:string)=>void,navigatorFor:()=>FileNavigator}} FileDocumentOptions */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { element, setText } from './dom.js';
import { request, requestResource } from './api.js';
import { renderCode, renderMarkdown } from './markdown.js';
import { iconButton, menu, tip } from './popups.js';
import { uiStorage } from './ui-state.js';
import { renderDocument, renderHtmlPreview, renderInteractiveHtml } from './document-renderers.js';
import { createFileBrowser, fileApplicationActions } from './file-browser.js';

// A read-only project document. UI reads never become the model's edit authorization.
/** @param {import('./dock.js').DockTab} tab @param {Session} initial @param {()=>void} ready @param {FileDocumentOptions} options */
export function createFileDocument(tab, initial, ready, { openFile, navigatorFor }) {
  const root = element('div', 'file-document');
  const toolbar = element('div', 'file-document-toolbar');
  const path = element('span', 'preview-path', tab.reference.replaceAll('/', ' / '));
  path.ariaLabel = '文件路径';
  path.title = tab.reference;
  const status = element('span', 'detail-metadata');
  status.role = 'status';
  const system = iconButton('ellipsis-outline', '文件操作', 'right-iconButton');
  /** @param {HTMLElement} anchor @param {import('./popups.js').Point} [point] */
  const showFileActions = async (anchor, point) => {
    const actions = await fileApplicationActions(initial.id, tab.reference, content);
    if (anchor.isConnected && !anchor.closest('[hidden], [inert]')) menu(anchor, actions, { point, align: 'end' });
  };
  system.addEventListener('click', () => showFileActions(system));
  path.addEventListener('contextmenu', event => {
    event.preventDefault();
    showFileActions(path, { x: event.clientX, y: event.clientY });
  });
  const refresh = iconButton('refresh-outline', '刷新文件', 'right-iconButton', 'Ctrl+Alt+R');
  const folder = iconButton('folder-open', '浏览项目文件', 'right-iconButton');
  folder.setAttribute('aria-expanded', 'false');
  folder.setAttribute('aria-controls', `file-navigator-${tab.id}`);
  const viewer = element('select', 'howhow-setting-select');
  viewer.ariaLabel = '渲染方式';
  for (const [value, label] of /** @type {const} */ ([['source', '源代码'], ['rendered', '渲染预览']])) {
    const option = element('option', '', label);
    option.value = value;
    viewer.append(option);
  }
  const html = /\.html?$/i.test(tab.reference);
  if (html) viewer.append(new Option('交互预览', 'interactive'));
  viewer.hidden = !html && !/\.md$/i.test(tab.reference);
  if (html) viewer.value = 'rendered';
  const autoKey = `howhow.file-auto.${initial.id}:${tab.reference}`;
  let automatic = uiStorage.getItem(autoKey) !== 'off';
  const auto = iconButton('pause-outline', '暂停自动刷新', 'right-iconButton');
  function describeAutoRefresh() {
    auto.ariaPressed = String(automatic);
    auto.ariaLabel = automatic ? '暂停自动刷新' : '开启自动刷新';
    tip(auto, auto.ariaLabel);
  }
  auto.addEventListener('click', () => {
    automatic = !automatic;
    uiStorage.setItem(autoKey, automatic ? 'on' : 'off');
    describeAutoRefresh();
  });
  describeAutoRefresh();
  toolbar.append(path, status, viewer, auto, refresh, system, folder);

  const row = element('div', 'file-document-row');
  row.dataset.filesNavigatorRow = '';
  const scrollElement = element('div', 'file-document-scroll');
  const content = element('div', 'summary-body');
  const more = element('button', 'quiet', '继续读取');
  more.hidden = true;
  scrollElement.append(content, more);
  const aside = element('aside', 'file-document-navigator');
  aside.id = `file-navigator-${tab.id}`;
  aside.ariaLabel = '项目文件';
  aside.hidden = true;
  const grip = element('div', 'file-navigator-resize');
  grip.role = 'separator';
  grip.ariaLabel = '调整文件树宽度';
  grip.ariaOrientation = 'vertical';
  grip.tabIndex = 0;
  aside.append(grip);
  row.append(scrollElement, aside);
  root.append(toolbar, row);

  const locationKey = `howhow.file-location.${initial.id}:${tab.reference}`;
  const navigatorKey = `howhow.file-navigator.${initial.id}:${tab.reference}`;
  const office = /\.(docx?|odt|pptx?|odp)$/i.test(tab.reference);
  const binary = office || /\.(png|jpe?g|gif|webp|bmp|svg|pdf|xlsx?|ods|csv|tsv)$/i.test(tab.reference);
  let startLine = Number(uiStorage.getItem(locationKey)) || 1;
  /** @type {{dispose():void} | undefined} */
  let documentView;
  /** @type {{kind:'idle'|'outdated'|'loading'|'ready'|'failed',next?:PageRequest|null|undefined}} */
  let state = { kind: 'idle' };
  let serial = 0;
  let text = '';
  /** @type {string} */
  let version;
  let visible = false;
  /** @type {string | undefined} */
  let signature;
  /** @type {HTMLElement[]} */
  const highlighted = [];
  /** @type {number | undefined} */
  let highlightTimer;
  /** @type {FileNavigator | undefined} */
  let navigator;
  let preferredWidth = 260;
  /** @type {{x:number,width:number,original:number}|undefined} */
  let drag;
  function applyWidth() {
    const available = row.clientWidth;
    const maximum = Math.max(180, available - (available >= 560 ? 336 : 120));
    const width = Math.max(180, Math.min(preferredWidth, maximum));
    row.style.setProperty('--file-tree-width', `${width}px`);
    grip.ariaValueMin = '180';
    grip.ariaValueMax = String(maximum);
    grip.ariaValueNow = String(width);
  }
  function saveWidth() { if (!navigator) return; navigator.width = preferredWidth; navigator.save(); }
  grip.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    drag = { x: event.clientX, width: aside.clientWidth, original: preferredWidth };
    grip.setPointerCapture(event.pointerId);
  });
  grip.addEventListener('pointermove', event => {
    if (!drag || !grip.hasPointerCapture(event.pointerId)) return;
    preferredWidth = drag.width + drag.x - event.clientX;
    applyWidth();
  });
  grip.addEventListener('pointerup', () => {
    if (!drag) return;
    drag = undefined;
    preferredWidth = Number(grip.ariaValueNow);
    saveWidth();
  });
  grip.addEventListener('lostpointercapture', () => {
    if (!drag) return;
    preferredWidth = drag.original;
    drag = undefined;
    applyWidth();
  });
  grip.addEventListener('keydown', event => {
    /** @type {Record<string,number>} */
    const widths = { ArrowLeft: aside.clientWidth + 16, ArrowRight: aside.clientWidth - 16, Home: 180, End: Number(grip.ariaValueMax) };
    const width = widths[event.key];
    if (width === undefined) return;
    event.preventDefault();
    preferredWidth = width;
    applyWidth();
    preferredWidth = Number(grip.ariaValueNow);
    saveWidth();
  });
  const resize = new ResizeObserver(applyWidth);
  resize.observe(row);

  /** @param {boolean} open */
  function setNavigatorOpen(open) {
    if (!navigator) return;
    if (open && !navigator.browser) {
      const entry = navigator;
      const browser = createFileBrowser(initial, {
        current: tab.reference,
        folders: entry.folders,
        onFolders: () => entry.save(),
        openFile: file => browser.root.dispatchEvent(new CustomEvent('howhow-preview-file', { bubbles: true, detail: file })),
      });
      entry.browser = browser;
    }
    if (open && navigator.browser) {
      navigator.browser.setCurrent(tab.reference);
      if (navigator.browser.root.parentElement !== aside) aside.append(navigator.browser.root);
    }
    aside.hidden = !open;
    folder.setAttribute('aria-expanded', String(open));
    if (navigator.open !== open) { navigator.open = open; navigator.save(); }
  }
  function attachNavigator(next = navigatorFor()) {
    const previous = navigator;
    if (previous !== next && previous?.browser?.root.parentElement === aside) previous.browser.root.remove();
    navigator = next;
    const open = next.open || !next.browser && uiStorage.getItem(navigatorKey) === 'open';
    uiStorage.removeItem(navigatorKey);
    if (!drag) preferredWidth = next.width;
    const reparent = next.browser?.root.parentElement !== aside;
    setNavigatorOpen(open);
    applyWidth();
    const browser = next.browser;
    if (browser && open && (previous !== next || reparent)) {
      const top = next.top;
      void browser.ready().then(() => {
        if (browser.root.parentElement === aside && !aside.hidden) aside.scrollTop = top;
      });
    }
  }
  aside.addEventListener('scroll', () => {
    if (navigator?.browser?.root.parentElement !== aside || !visible || aside.hidden) return;
    navigator.top = aside.scrollTop;
    navigator.save();
  }, { passive: true });

  folder.addEventListener('click', () => setNavigatorOpen(aside.hidden === true));
  aside.addEventListener('howhow-preview-file', event => {
    if (row.clientWidth < 400 || matchMedia('(width < 768px)').matches) setNavigatorOpen(false);
    openFile(event.detail);
  });
  root.addEventListener('keydown', event => {
    if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || aside.hidden) return;
    event.preventDefault();
    setNavigatorOpen(false);
    folder.focus();
  });

  function clearHighlight() {
    clearTimeout(highlightTimer);
    for (const row of highlighted) row.removeAttribute('data-file-target');
    highlighted.length = 0;
  }

  /** @type {AbortController} */
  let interactive;
  let showingMarkdown = false;
  function renderText() {
    interactive?.abort();
    clearHighlight();
    const mode = viewer.value;
    const wasMarkdown = showingMarkdown;
    showingMarkdown = mode === 'rendered' && !html;
    if (mode === 'interactive' && html) {
      interactive = new AbortController();
      const { signal } = interactive;
      content.replaceChildren(element('p', 'detail-metadata', '正在打开交互预览…'));
      void renderInteractiveHtml(content, initial.id, tab.reference, signal).catch(/** @param {unknown} error */ (error) => {
        if (!signal.aborted) content.replaceChildren(element('p', 'dialog-error', errorMessage(error)));
      });
    } else if (mode === 'rendered' && html) renderHtmlPreview(content, text);
    else if (showingMarkdown) {
      if (!wasMarkdown) content.replaceChildren();
      renderMarkdown(content, text);
    } else renderCode(content, text, tab.reference.split('.').at(-1));
  }

  /** @param {number} line @param {number} last */
  function positionLines(line, last) {
    const code = content.querySelector('code');
    const target = code?.children[line - startLine];
    if (!code || !(target instanceof HTMLElement) || last < line) return;
    scrollElement.scrollTop += target.getBoundingClientRect().top - scrollElement.getBoundingClientRect().top - 36;
    clearHighlight();
    for (let number = line; number <= last; number++) {
      const row = code.children[number - startLine];
      if (row instanceof HTMLElement) {
        row.dataset.fileTarget = String(number);
        highlighted.push(row);
      }
    }
    highlightTimer = setTimeout(clearHighlight, 2000);
    setText(status, `第 ${line === last ? line : `${line}–${last}`} 行 · 只读`);
  }

  /** @param {PageRequest} [page] @param {{from?:number,target?:number,endLine?:number|undefined}} [options] @returns {Promise<void>} */
  async function load(page, { from, target, endLine } = {}) {
    if (!page && !target && !getSelection()?.isCollapsed && content.contains(getSelection()?.anchorNode ?? null)) {
      state = { kind: 'outdated', next: state.next };
      setText(status, '文件需要更新，结束文本选择后刷新。');
      return;
    }
    const previous = state;
    const top = scrollElement.scrollTop;
    const own = ++serial;
    state = { kind: 'loading' };
    refresh.disabled = more.disabled = true;
    try {
      if (binary) {
        const route = office ? 'office-preview' : 'resource';
        const response = await requestResource(`/api/sessions/${initial.id}/${route}`, { method: 'POST', body: { path: tab.reference } });
        const blob = await response.blob();
        if (own !== serial) return;
        documentView?.dispose();
        const loaded = await renderDocument(content, blob, office ? `${tab.reference}.pdf` : tab.reference, scrollElement);
        if (own !== serial) { loaded?.dispose(); return; }
        documentView = loaded;
        state = { kind: 'ready' };
        setText(status, '只读');
        more.hidden = true;
        ready();
        return;
      }
      const line = from ?? startLine;
      const body = page ?? (target || line > 1 ? { path: tab.reference, line } : { path: tab.reference, offset: 0, limit: 32768 });
      const result = await request(wire.filePreview, `/api/sessions/${initial.id}/file`, { method: 'POST', body });
      if (own !== serial) return;
      if (!page && !target && result.version === version && ['ready', 'outdated'].includes(previous.kind)) {
        state = { kind: 'ready', next: previous.next };
        return;
      }
      if (page && result.version !== version) { await load(); return; }
      if (target && from !== undefined && from < target && result.range.end_line < target) {
        await load(undefined, { from: target, target, endLine });
        return;
      }
      version = result.version;
      if (!page) {
        startLine = result.range.start_line;
        uiStorage.setItem(locationKey, String(startLine));
      }
      text = page ? text + result.content : result.content;
      renderText();
      const next = result.next && (result.unit === 'lines' ? { path: tab.reference, line: result.next.offset } : result.next);
      state = { kind: 'ready', next };
      more.hidden = !next;
      setText(status, `第 ${startLine} 行起 · ${next ? '已读取部分文件' : '已到文件末尾'} · 只读`);
      scrollElement.scrollTop = top;
      ready();
      if (target) positionLines(target, Math.min(endLine ?? target, result.range.end_line));
    } catch (error) {
      if (own !== serial) return;
      state = { kind: 'failed' };
      setText(status, errorMessage(error));
    } finally {
      if (own === serial) refresh.disabled = more.disabled = false;
    }
  }

  function refreshFile() {
    clearHighlight();
    return load();
  }
  refresh.addEventListener('click', refreshFile);
  more.addEventListener('click', () => { if (state.kind === 'ready' && state.next) void load(state.next); });
  viewer.addEventListener('change', renderText);
  const refreshVisible = () => { if (automatic && visible && state.kind !== 'loading') void load(); };
  const selectionEnded = () => { if (visible && state.kind === 'outdated' && getSelection()?.isCollapsed) void load(); };
  window.addEventListener('focus', refreshVisible);
  document.addEventListener('selectionchange', selectionEnded);

  return {
    root,
    scrollElement,
    /** @param {number} line @param {number} endLine */
    locate(line, endLine) {
      if (binary || viewer.value === 'rendered') return;
      if (content.contains(getSelection()?.anchorNode ?? null)) getSelection()?.removeAllRanges();
      clearHighlight();
      return load(undefined, { from: Math.max(1, line - 20), target: line, endLine });
    },
    refresh: refreshFile,
    attachNavigator,
    focusFileSearch() {
      setNavigatorOpen(true);
      navigator?.browser?.focusSearch();
    },
    focusNavigator() {
      if (aside.hidden) folder.focus({ preventScroll: true });
      else navigator?.browser?.focusCurrent();
    },
    dispose() {
      interactive?.abort();
      resize.disconnect();
      serial++;
      clearHighlight();
      documentView?.dispose();
      if (navigator?.browser?.root.parentElement === aside) navigator.browser.root.remove();
      window.removeEventListener('focus', refreshVisible);
      document.removeEventListener('selectionchange', selectionEnded);
    },
    /** @param {boolean} shown */
    visible(shown) {
      visible = shown;
      if (!shown) clearHighlight();
      else {
        if (state.kind !== 'loading' && (!binary || state.kind !== 'ready')) void load();
      }
    },
    /** @param {Session} snapshot */
    update(snapshot) {
      const next = JSON.stringify([
        snapshot.runs.flatMap(run => (run.files ?? []).filter(file => file.path === tab.reference)
          .map(file => [file.after, file.confirmation, file.eligibility, run.undo])),
        snapshot.commands?.filter(command => command.state.kind === 'finished').map(command => command.id),
      ]);
      if (next === signature) return;
      const changed = signature !== undefined;
      signature = next;
      if (changed) refreshVisible();
    },
  };
}
