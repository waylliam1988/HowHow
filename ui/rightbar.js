/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('./layout.js').Geometry} Geometry */
/** @typedef {import('./layout.js').Presentation} Presentation */
/** @typedef {import('./dock.js').DockLayout} DockLayout */
/** @typedef {import('./dock.js').DockPane} DockPane */
/** @typedef {import('./dock.js').DockTab} DockTab */
/** @typedef {import('./dock.js').DockRect} DockRect */
/** @typedef {import('./dock.js').DocumentKind} DocumentKind */
/** @typedef {{open: boolean, width: number, folders: Set<string>, top: number, save(): void, browser?:ReturnType<typeof import('./file-browser.js').createFileBrowser>}} FileNavigator */
/** @typedef {{ root: HTMLElement, scrollElement?: HTMLElement, update?: (session: Session) => void,
 * dispose?: () => void, visible?: (shown: boolean) => void, refresh?: () => unknown,
 * attachNavigator?: (navigator: FileNavigator) => void, locate?: (line: number, endLine: number) => unknown,
 * focusFileSearch?: () => void, focusSearch?: () => void, focusNavigator?: () => void,
 * selectReviewFile?: (path: string) => void }} DocumentController */
/** @typedef {{cell: HTMLDivElement, section: HTMLElement, header: HTMLDivElement, body: HTMLDivElement,
 * tab: DockTab, controller?: DocumentController, wasVisible?: boolean, resize?:HTMLDivElement}} TabHost */
/** @typedef {{ notify: ReturnType<typeof import('./notices.js').createNotices>,
 * renderContent: (tab: DockTab, session: Session, navigator: () => FileNavigator) => DocumentController,
 * onPresentation: (presentation: Presentation) => void, openProjectFile: () => unknown,
 * newTerminal: (shell?: string, target?: string, replace?: string) => unknown }} RightbarOptions */
import * as wire from './contracts.js';
import { array, boolean, errorMessage, isRecord, number, optional, shape, storedValue, string } from './validation.js';
import { matchesShortcut, terminalShortcut } from './preferences.js';
import { uiStorage } from './ui-state.js';
// Documents can share two docked panes or open as floating panels.
import { element, icon, focusWithoutRing, isMobileDevice, requiredElement } from './dom.js';
import { menu, tip, iconButton } from './popups.js';
import { request, httpCode } from './api.js';
import { formDialog } from './dialogs.js';
import { createRightbarDrag } from './rightbar-drag.js';
import { createRightbarGuide } from './rightbar-guide.js';
import { emptyLayout, loadLayout, tabById, paneOf, closeTab, moveTab, splitPane, replaceTab, floatTab, floatRect } from './dock.js';
const navigatorSettings = shape({ open: optional(boolean), width: optional(number), folders: optional(array(string)), top: optional(number) });
const toolTitleFields = shape({ path: optional(string), command: optional(string), pattern: optional(string) });
const prefix = 'howhow.rightbar.';
const glyphs = { guide: 'compass', changes: 'edit-outline', review: 'code-outline', git: 'branch-outline', tool: 'inspect-outline', summary: 'api-outline', file: 'code-outline', files: 'folder-open', terminal: 'terminal-outline', info: 'inspect-outline' };
/** @param {RightbarOptions} options */
export function createRightbar({ notify, renderContent, onPresentation, openProjectFile, newTerminal }) {
  const panel = requiredElement('#rightbar'); const panelBody = requiredElement('.right-panelBody', HTMLElement, panel);
  const opener = requiredElement('#rightbar-open', HTMLButtonElement);
  const surface = element('div', 'dock-surface'); const grid = element('div', 'dock-tabLayout'); surface.append(grid); panelBody.replaceChildren(surface);
  /** @type {Map<string, DockLayout>} */ const records = new Map([]);
  /** @type {Map<string, TabHost>} */ const hosts = new Map([]);
  /** @type {Map<string, number>} */ const restores = new Map([]);
  /** @type {Map<string, FileNavigator>} */ const navigators = new Map([]);
  /** @type {Session | null} */ let snapshot = null;
  let record = emptyLayout();
  /** @type {Geometry | undefined} */ let geometry;
  /** @type {number | undefined} */
  let openingTimer;
  let flashSerial = 0;
  const key = /** @param {string | null | undefined} id */ (id) => `${snapshot?.id}:${id}`;
  /** @param {DocumentController} controller */
  const scrollPort = controller => controller.scrollElement ?? controller.root;
  const activePane = () => record.panes.find(pane => pane.id === record.activePane) ?? record.panes[0];
  const activeTab = () => record.floats.find(item => item.tab === record.activePane)?.tab ?? activePane()?.selected;
  /** @param {string} id */
  function navigatorFor(id) {
    const name = key('navigator:' + (paneOf(record, id)?.id ?? id));
    const current = navigators.get(name);
    if (current) return current;
    const settings = storedValue(uiStorage.getItem(prefix + name), navigatorSettings);
    /** @type {FileNavigator} */
    const navigator = {
        open: settings?.open === true, width: Number(settings?.width) || 260,
        folders: new Set(settings?.folders ?? []), top: Number(settings?.top) || 0,
        save() { uiStorage.setItem(prefix + name, JSON.stringify({ open: this.open, width: this.width, folders: [...this.folders], top: this.top })); },
    };
    navigators.set(name, navigator);
    return navigator;
  }
  /** @param {string} id */
  function load(id) {
    const previous = records.get(id);
    if (previous) return previous;
    const layout = loadLayout(storedValue(uiStorage.getItem(prefix + id), isRecord));
    records.set(id, layout);
    return layout;
  }
  function persist() {
    if (!snapshot || !record) return;
    try { uiStorage.setItem(prefix + snapshot.id, JSON.stringify(record)); }
    catch (error) { notify(`右栏布局未能保存，当前文档仍可查看：${errorMessage(error)}`); }
  }
  /** @param {string} id */
  function visible(id) { return !!snapshot && (record.floats.some(item => item.tab === id) || record.view === 'expanded' && record.panes.some(pane => pane.selected === id)); }
  function remember() {
    if (!snapshot || !record) return;
    for (const tab of record.tabs) { const host = hosts.get(key(tab.id)); if (host?.controller && visible(tab.id) && !restores.has(key(tab.id))) tab.scrollTop = scrollPort(host.controller).scrollTop; }
    persist();
  }
  /** @param {string} id */
  function restore(id, final = false) {
    const own = key(id); const host = hosts.get(own); const top = restores.get(own);
    if (top === undefined || !visible(id) || !host?.controller) return;
    const root = scrollPort(host.controller); if (!final && top > root.scrollHeight - root.clientHeight) return;
    root.scrollTop = top; restores.delete(own);
  }
  /** @param {Pick<DockTab, 'kind' | 'reference' | 'title'>} tab */
  function title(tab) {
    if (tab.kind === 'files') return '项目文件';
    if (tab.kind === 'terminal') return tab.title || '终端';
    if (tab.kind === 'git') return '本地变更';
    if (tab.kind === 'info') return '会话信息';
    if (tab.kind === 'guide') return '新标签页';
    if (!snapshot) return tab.reference;
    if (tab.kind === 'review') { const at = snapshot.runs.findIndex(run => run.id === tab.reference); return at < 0 ? '审阅改动' : `审阅 · 第 ${at + 1} 轮`; }
    if (tab.kind === 'changes') { const at = snapshot.runs.findIndex(run => run.id === tab.reference); return at < 0 ? '文件改动' : `文件改动 · 第 ${at + 1} 轮`; }
    if (tab.kind === 'summary') { const at = snapshot.messages.filter(message => message.role === 'summary').findIndex(message => message.id === tab.reference); return `上下文摘要${at < 0 ? '' : ` · ${at + 1}`}`; }
    if (tab.kind === 'file') return tab.reference;
    const found = snapshot.messages.flatMap(message => message.blocks).find(block => block.id === tab.reference);
    const block = found?.kind === 'tool' ? found : undefined;
    if (block?.name === 'run') return 'Agent · PowerShell';
    const args = storedValue(block?.arguments ?? null, toolTitleFields);
    const result = toolTitleFields(block?.result) ? block.result : undefined;
    return [block?.name ?? '工具详情', result?.path ?? args?.path ?? args?.command?.split('\n')[0] ?? args?.pattern].filter(Boolean).join(' · ');
  }
  function ensureGuides() {
    for (const pane of record.panes) if (!pane.tabs.length) {
      const id = `guide:${pane.id}`; if (!tabById(record, id)) record.tabs.push({ id, kind: 'guide', reference: '', scrollTop: 0 });
      pane.tabs.push(id); pane.selected = id;
    }
  }
  function publish() { onPresentation(record.view === 'expanded' ? { kind: 'expanded', mode: record.mode } : { kind: 'collapsed' }); }
  /** @param {DockPane} pane */
  function splitAllowed(pane) {
    if (record.panes.length >= 2) return false;
    const host = hosts.get(key(pane.selected)); const strip = host?.header.querySelector('[data-dock-strip]');
    if (!host || !strip?.clientWidth || !host.section.clientWidth) return true;
    const chips = strip.querySelector('[data-dock-strip-tabs]'); const fill = strip.querySelector('[data-dock-strip-fill]');
    const borders = Math.max(0, host.section.getBoundingClientRect().width - strip.getBoundingClientRect().width);
    const fixed = Math.max(0, strip.clientWidth - (chips?.getBoundingClientRect().width ?? 0) - (fill?.getBoundingClientRect().width ?? 0));
    return host.section.clientWidth / 2 - borders >= fixed + 100;
  }
  /** @param {string} id */
  function dispose(id) { const host = hosts.get(key(id)); host?.controller?.dispose?.(); host?.cell.remove(); hosts.delete(key(id)); restores.delete(key(id)); }
  /** @param {string} id */
  function canClose(id) {
    const tab = record && tabById(record, id);
    if (!tab) return false;
    return tab.kind !== 'guide' || record.panes.length !== 1 || record.panes[0]?.tabs.length !== 1;
  }
  /** @param {string} reference */
  function closeTerminal(reference) {
    void request(wire.terminalClosed, '/api/terminals/' + reference + '/close', { method: 'POST' }).catch(/** @param {unknown} error */ (error) => {
      if (httpCode(error) !== 'TerminalNotFound') console.warn('关闭终端失败', error);
    });
  }
  /** @param {string} id */
  function remove(id) {
    if (!canClose(id)) return;
    const tab = tabById(record, id);
    remember();
    closeTab(record, id); dispose(id); ensureGuides(); draw(); publish();
    if (tab?.kind === 'terminal') closeTerminal(tab.reference);
    const target = hosts.get(key(activeTab()))?.header.querySelector('[role="tab"][aria-selected="true"]'); if (target instanceof HTMLElement) focusWithoutRing(target);
  }
  function collapse(returnFocus = false) { if (!record) return; remember(); record.view = 'collapsed'; draw(); publish(); if (returnFocus) focusWithoutRing(opener); }
  /** @param {string} id */
  function select(id, focus = false) {
    remember(); const pane = paneOf(record, id);
    if (pane) { pane.selected = id; record.activePane = pane.id; record.view = 'expanded'; }
    else { const at = record.floats.findIndex(item => item.tab === id); if (at < 0) return; record.floats.push(...record.floats.splice(at, 1)); record.activePane = id; }
    draw(); publish(); if (focus) { const target = hosts.get(key(id))?.header.querySelector(`[data-dock-tab="${CSS.escape(id)}"]`); if (target instanceof HTMLElement) focusWithoutRing(target); }
  }
  /** @param {string} id */
  function flash(id) {
    const section = hosts.get(key(id))?.section; if (!(section instanceof HTMLElement)) return;
    section.dataset.sidebarRightFlash = ++flashSerial % 2 ? 'odd' : 'even';
    section.addEventListener('animationend', () => delete section.dataset.sidebarRightFlash, { once: true }); setTimeout(() => delete section.dataset.sidebarRightFlash, 1000);
  }
  /**
   * @param {DocumentKind} kind
   * @param {string} [reference]
   * @param {string} [targetId]
   */
  function open(kind, reference = '', targetId) {
    if (!snapshot) return; remember(); const pane = record.panes.find(pane => pane.id === targetId) ?? activePane();
    if (kind === 'changes' && !reference) reference = snapshot.runs.filter(run => run.files?.length).at(-1)?.id ?? '';
    if (!pane) return;
    const id = kind === 'guide' ? `guide:${pane.id}` : `${kind}:${reference}`;
    if (tabById(record, id)) { const already = visible(id); select(id); if (already) flash(id); return; }
    record.tabs.push({ id, kind, reference, scrollTop: 0 });
    if (kind !== 'guide') {
      for (const old of [...pane.tabs]) if (tabById(record, old)?.kind === 'guide') { pane.tabs = pane.tabs.filter(id => id !== old); record.tabs = record.tabs.filter(tab => tab.id !== old); dispose(old); }
      if (!record.panes.includes(pane)) record.panes.push(pane);
    }
    pane.tabs.push(id); pane.selected = id; record.activePane = pane.id;
    if (record.view !== 'expanded') { panel.dataset.sidebarRightOpening = ''; clearTimeout(openingTimer); openingTimer = setTimeout(() => delete panel.dataset.sidebarRightOpening, 600); }
    record.view = 'expanded'; draw(); publish();
  }
  /** @param {string} targetId @param {'left' | 'right'} [edge] @param {string} [moveId] */
  function split(targetId, edge = 'right', moveId) {
    const source = record.panes.find(pane => pane.id === targetId); if (!source || !splitAllowed(source)) return;
    remember(); const pane = splitPane(record, targetId, edge, moveId); if (!pane) return; ensureGuides(); draw(); publish();
  }
  /** @param {string} id @param {string} [paneId] @param {number} [index] */
  function dock(id, paneId = record.panes[0]?.id ?? 'main', index) { remember(); moveTab(record, id, paneId, index); record.view = 'expanded'; ensureGuides(); draw(); publish(); }
  /** @param {string} id @param {DockRect} rect */
  function floating(id, rect) { remember(); floatTab(record, id, rect); ensureGuides(); draw(); publish(); }
  function toggleFullscreen() {
    if (!record || record.view !== 'expanded') return;
    if (geometry?.drawer) collapse(true); else { record.mode = record.mode === 'fullscreen' ? 'push' : 'fullscreen'; persist(); publish(); updateMode(); }
  }
  /** @param {DockTab} tab */
  function renameTerminal(tab) {
    const session = snapshot?.id;
    if (!session) return;
    formDialog('重命名终端', form => {
      const input = element('input', 'field-input');
      input.value = title(tab);
      input.ariaLabel = '终端名称';
      input.maxLength = 100;
      input.required = true;
      form.append(input);
      return input;
    }, async input => {
      const result = await request(wire.terminalTitle, '/api/terminals/' + tab.reference, { method: 'PUT', body: { title: input.value } });
      setTerminalTitle(session, tab.id, result.title);
    }, '保存');
  }
  /** @param {string} session @param {string} id @param {string | null} value */
  function setTerminalTitle(session, id, value) {
    if (snapshot?.id !== session) return;
    const tab = tabById(record, id);
    if (!tab || tab.title === value) return;
    if (value === null) delete tab.title;
    else tab.title = value;
    for (const chip of grid.querySelectorAll('[data-dock-tab="' + CSS.escape(id) + '"]')) {
      const label = chip.querySelector('.dock-tabTitle');
      if (label?.lastChild) label.lastChild.textContent = value;
      if (chip instanceof HTMLElement && value) tip(chip, value);
    }
    const float = hosts.get(key(id))?.header.querySelector('.dock-floatTitle .dock-tabTitle');
    if (float?.lastChild) float.lastChild.textContent = value;
    persist();
  }
  /** @param {string} id @param {HTMLElement} anchor @param {import('./popups.js').Point} [point] */
  function tabMenu(id, anchor, point) {
    const pane = paneOf(record, id); const at = pane?.tabs.indexOf(id) ?? -1; const tab = tabById(record, id);
    if (!tab) return;
    menu(anchor, [
      ...(tab.kind === 'terminal' ? [{ label: '重命名终端', run: () => renameTerminal(tab) }, { separator: true }] : []),
      { label: '关闭', shortcut: 'Ctrl+Alt+W', disabled: !canClose(id), run: () => remove(id) },
      { label: '关闭其他标签页', disabled: !pane || pane.tabs.length < 2, run() { for (const other of [...(pane?.tabs ?? [])]) if (other !== id) remove(other); } },
      { label: '关闭右侧标签页', disabled: !pane || at === pane.tabs.length - 1, run() { for (const other of pane?.tabs.slice(at + 1) ?? []) remove(other); } },
      { separator: true }, { label: '分栏', icon: 'dock-split', disabled: !pane || !splitAllowed(pane), run: () => { if (pane) split(pane.id); } },
      ...(record.panes.length === 2 && pane && tab.kind !== 'guide' ? [{ label: '移到另一栏', run: () => dock(id, record.panes.find(other => other !== pane)?.id) }] : []),
      ...(!pane ? [{ label: '收回到侧边栏', run: () => dock(id) }] : []),
    ], { point, className: 'dock-menu' });
  }
  /** @param {DockTab} tab */
  function guide(tab) {
    return createRightbarGuide({
      pane: () => paneOf(record, tab.id) ?? activePane(),
      getSession: () => snapshot, open, openProjectFile, newTerminal, title,
    });
  }

  /** @param {DockTab} tab @returns {TabHost} */
  function makeHost(tab) {
    const cell = element('div', 'dock-tabCell'); const section = element('section', 'dock-tabHost dock-pane'); section.tabIndex = -1;
    const header = element('div', 'dock-tabHostHeader'); const body = element('div', 'dock-tabHostBody dock-paneBody'); body.dataset.dockPaneBody = '';
    section.append(header, body); cell.append(section); grid.append(cell); const host = { cell, section, header, body, tab };
    section.addEventListener('pointerdown', event => {
      if (event.target instanceof Element && event.target.closest('[data-dock-strip-chrome], [data-dock-split-control]')) return;
      const pane = paneOf(record, tab.id);
      if (pane) record.activePane = pane.id;
      else { const at = record.floats.findIndex(item => item.tab === tab.id); if (at >= 0) { record.floats.push(...record.floats.splice(at, 1)); record.activePane = tab.id; record.floats.forEach((item, index) => { const host = hosts.get(key(item.tab)); if (host) host.cell.style.order = String(index + 1); }); } }
      assignLegacyIds(); persist();
    });
    section.addEventListener('focusin', event => {
      if (event.target instanceof Element && event.target.closest('[data-dock-strip-chrome], [data-dock-split-control]')) return;
      record.activePane = paneOf(record, tab.id)?.id ?? tab.id; assignLegacyIds(); persist();
    }); return host;
  }
  /** @param {TabHost} host @param {DockTab} tab */
  function content(host, tab) {
    if (!snapshot) return;
    if (!host.controller) {
      host.controller = tab.kind === 'guide' ? guide(tab) : renderContent(tab, snapshot, () => navigatorFor(tab.id));
      const root = host.controller.root; root.classList.add('right-tabBody', 'right-view'); root.role = 'tabpanel';
      root.id = `document-${snapshot.id}-${tab.id}`; root.dataset.rightbarKind = tab.kind; root.dataset.documentId = tab.id; host.body.append(root);
      const port = scrollPort(host.controller);
      port.addEventListener('scroll', () => { if (!visible(tab.id) || restores.has(key(tab.id))) return; tab.scrollTop = port.scrollTop; persist(); }, { passive: true });
      const cancel = () => restores.delete(key(tab.id)); for (const name of ['wheel', 'pointerdown', 'keydown']) root.addEventListener(name, cancel, { passive: true });
      restores.set(key(tab.id), tab.scrollTop); host.controller.update?.(snapshot);
    }
    const shown = visible(tab.id);
    if (host.wasVisible !== shown) { if (shown) restores.set(key(tab.id), tab.scrollTop); host.wasVisible = shown; host.controller.visible?.(shown); }
    if (shown && tab.kind === 'file') host.controller.attachNavigator?.(navigatorFor(tab.id));
    if (visible(tab.id)) requestAnimationFrame(() => { if (host.cell.isConnected) restore(tab.id); });
  }
  /** @param {DockPane} pane @param {TabHost} host */
  function makeStrip(pane, host) {
    const strip = element('div', 'dock-tabStrip'); strip.role = 'tablist'; strip.dataset.dockStrip = pane.id;
    const tabs = element('div', 'dock-stripTabs'); tabs.role = 'presentation'; tabs.dataset.dockStripTabs = pane.id;
    /** @type {Map<string,HTMLDivElement>} */ const chips = new Map([]);
    pane.tabs.forEach((id, index) => {
      if (index) tabs.append(element('div', 'dock-slot'));
      const tab = tabById(record, id);
      if (!tab) return;
      const selected = pane.selected === id; const quiet = !canClose(id);
      const chip = element('div', `dock-tab${selected ? ' dock-tabActive' : ''}${quiet ? ' dock-tabQuiet' : ''}`); chip.role = 'tab'; chip.tabIndex = selected ? 0 : -1; chip.ariaSelected = String(selected);
      chip.dataset.dockTab = id; chip.dataset.dockKind = tab.kind; chip.setAttribute('aria-controls', `document-${snapshot?.id}-${id}`);
      const label = element('span', 'dock-tabTitle'); label.dataset.dockTabTitle = ''; label.append(icon(glyphs[tab.kind], 16), document.createTextNode(title(tab))); chip.append(label); chips.set(id, chip); tip(chip, title(tab));
      if (!quiet) {
        const close = iconButton('close-fill', '关闭', 'dock-tabClose', 'Ctrl+Alt+W'); close.dataset.dockTabClose = id;
        close.firstElementChild?.setAttribute('width', '14'); close.firstElementChild?.setAttribute('height', '14');
        close.addEventListener('pointerdown', event => event.stopPropagation()); close.addEventListener('click', event => { event.stopPropagation(); remove(id); }); chip.append(close);
      }
      chip.addEventListener('click', () => { if (!drag.suppressesClick(id)) select(id, true); });
      if (tab.kind === 'terminal') chip.addEventListener('dblclick', () => renameTerminal(tab));
      chip.addEventListener('auxclick', event => { if (event.button === 1 && event.buttons === 0) { event.preventDefault(); if (!quiet) remove(id); } });
      chip.addEventListener('mousedown', event => { if (event.button === 1) event.preventDefault(); });
      chip.addEventListener('contextmenu', event => { event.preventDefault(); if (!quiet) tabMenu(id, chip); });
      chip.addEventListener('keydown', event => {
        if (event.target !== chip || event.isComposing || event.ctrlKey || event.altKey || event.metaKey) return;
        if (event.key === 'ContextMenu' || event.shiftKey && event.key === 'F10') { event.preventDefault(); tabMenu(id, chip); return; }
        if (event.shiftKey) return;
        const at = pane.tabs.indexOf(id); const next = { ArrowLeft: pane.tabs[(at - 1 + pane.tabs.length) % pane.tabs.length], ArrowRight: pane.tabs[(at + 1) % pane.tabs.length], Home: pane.tabs[0], End: pane.tabs.at(-1) }[event.key];
        if (next) { event.preventDefault(); chips.get(next)?.focus(); }
        else if (['Enter', ' '].includes(event.key)) { event.preventDefault(); select(id, true); }
        else if (event.key === 'Delete' && !quiet) { event.preventDefault(); remove(id); }
      });
      if (tab.kind !== 'guide') chip.addEventListener('pointerdown', event => drag.arm(event, { tabId: id, mode: 'tab', source: chip })); tabs.append(chip);
    });
    strip.append(tabs);
    if (!pane.tabs.some(id => tabById(record, id)?.kind === 'guide')) { const add = iconButton('plus-outline', '新标签页', 'dock-addTab'); add.firstElementChild?.setAttribute('width', '14'); add.firstElementChild?.setAttribute('height', '14'); add.dataset.dockAddTab = pane.id; add.addEventListener('click', () => open('guide', '', pane.id)); strip.append(add); }
    const fill = element('div', 'dock-stripFill'); fill.dataset.dockStripFill = ''; const chrome = element('div', 'dock-stripChrome'); chrome.dataset.dockStripChrome = '';
    const splitButton = iconButton('dock-split', splitAllowed(pane) ? '分栏' : record.panes.length === 2 ? '已达两格上限' : '栏宽不足，拖宽侧边栏后再分栏', 'dock-iconButton', 'Ctrl+\\');
    const splitControl = element('span'); splitControl.dataset.dockSplitControl = ''; splitControl.append(splitButton);
    splitButton.dataset.dockSplitButton = pane.id; splitButton.disabled = !splitAllowed(pane); if (splitButton.disabled) splitButton.dataset.dockSplitBlocked = record.panes.length === 2 ? 'budget' : 'width';
    tip(splitControl, splitButton.dataset.tooltip ?? '分栏', 'Ctrl+\\'); splitButton.removeAttribute('data-tooltip');
    if (splitButton.disabled) {
      splitControl.tabIndex = 0;
      splitControl.ariaLabel = splitControl.dataset.tooltip ?? null;
    }
    splitButton.addEventListener('click', () => split(pane.id));
    if (pane === record.panes.at(-1)) {
      const mode = iconButton(geometry?.fullscreen ? 'exit-fullscreen' : 'fullscreen', geometry?.fullscreen ? '退出全屏' : '全屏显示', 'right-iconButton', 'Ctrl+Alt+Enter'); mode.id = 'rightbar-mode'; mode.dataset.sidebarRightMode = geometry?.fullscreen ? 'push' : 'fullscreen'; mode.addEventListener('click', toggleFullscreen);
      const close = iconButton('panel-left-outline', '收起右侧栏', 'right-iconButton', 'Ctrl+Alt+B'); close.id = 'rightbar-collapse'; close.dataset.sidebarRightToggle = ''; close.firstElementChild?.classList.add('right-collapseGlyph'); close.addEventListener('click', () => collapse(true)); chrome.append(mode, close);
    }
    strip.append(fill, splitControl); if (chrome.childNodes.length) strip.append(chrome); host.header.replaceChildren(strip);
    const fade = () => { const start = tabs.scrollLeft > 1; const end = tabs.scrollLeft + tabs.clientWidth < tabs.scrollWidth - 1; const value = [start ? 'start' : '', end ? 'end' : ''].filter(Boolean).join(' '); if (value) tabs.dataset.dockStripScroll = value; else delete tabs.dataset.dockStripScroll; };
    tabs.addEventListener('scroll', () => { pane.stripScroll = tabs.scrollLeft; fade(); }, { passive: true });
    requestAnimationFrame(() => { tabs.scrollLeft = pane.stripScroll ?? 0; chips.get(pane.selected ?? '')?.scrollIntoView({ block: 'nearest', inline: 'nearest' }); fade(); });
  }
  /** @param {DockLayout['floats'][number]} item @param {TabHost} host */
  function makeFloat(item, host) {
    const tab = tabById(record, item.tab);
    if (!tab) return; const strip = element('div', 'dock-tabStrip dock-floatHeader'); strip.dataset.dockFloatMove = item.tab;
    const titleNode = element('div', 'dock-tab dock-floatTitle'); const label = element('span', 'dock-tabTitle'); label.append(icon(glyphs[tab.kind], 16), document.createTextNode(title(tab))); titleNode.append(label);
    const fill = element('div', 'dock-stripFill');
    const dockButton = iconButton('panel-left-outline', '收回到侧边栏', 'dock-iconButton'); dockButton.firstElementChild?.classList.add('dock-dockGlyph'); dockButton.dataset.redockTab = item.tab; dockButton.addEventListener('click', () => dock(item.tab));
    const close = iconButton('close-outline', '关闭', 'dock-iconButton'); close.dataset.dockCloseFloat = item.tab; close.addEventListener('click', () => remove(item.tab));
    strip.append(titleNode, fill, dockButton, close); strip.addEventListener('pointerdown', event => { if (!(event.target instanceof Element && event.target.closest('button'))) drag.arm(event, { tabId: item.tab, mode: 'float-move', source: strip, rect: item.rect }); }); host.header.replaceChildren(strip);
    if (!host.resize) {
      const handle = element('div', 'dock-floatResize');
      handle.dataset.dockFloatResize = item.tab;
      handle.addEventListener('pointerdown', event => {
        const rect = record.floats.find(floating => floating.tab === tab.id)?.rect;
        if (rect) drag.arm(event, { tabId: item.tab, mode: 'float-resize', source: handle, rect });
      });
      host.section.append(handle);
      host.resize = handle;
    }
    host.resize.hidden = false;
  }
  function assignLegacyIds() {
    grid.querySelectorAll('[data-changes]').forEach(node => node.removeAttribute('id'));
    const active = hosts.get(key(activeTab())); active?.controller?.root.querySelectorAll('[data-changes]').forEach(node => { node.id = node.getAttribute('data-changes') ?? ''; });
    document.querySelector('#rightbar-tabs')?.removeAttribute('id'); document.querySelector('#rightbar-body')?.removeAttribute('id');
    const main = hosts.get(key(record.panes[0]?.selected)); const tabs = main?.header.querySelector('[data-dock-strip-tabs]'); if (tabs) tabs.id = 'rightbar-tabs'; if (main) main.body.id = 'rightbar-body';
  }
  function updateMode() {
    const button = document.getElementById('rightbar-mode'); if (!(button instanceof HTMLButtonElement)) return;
    const full = geometry?.fullscreen; button.replaceChildren(icon(full ? 'exit-fullscreen' : 'fullscreen', 16)); button.dataset.sidebarRightMode = full ? 'push' : 'fullscreen'; button.ariaLabel = full ? '退出全屏' : '全屏显示'; tip(button, button.ariaLabel, 'Ctrl+Alt+Enter');
  }
  function updateTracks() {
    const sum = record.panes.reduce((value, pane) => value + pane.share, 0);
    const tracks = record.panes.map(pane => `minmax(0,${pane.share / sum}fr)`).join(' 0px ');
    grid.style.gridTemplateColumns = tracks;
  }
  function draw() {
    if (!record || !snapshot) return;
    ensureGuides(); const shown = record.view === 'expanded'; panel.toggleAttribute('data-sidebar-right-open', shown); panel.ariaHidden = String(!shown && !record.floats.length); panel.inert = false;
    opener.hidden = shown && !isMobileDevice(); opener.disabled = shown; opener.classList.toggle('right-expand-expanded', shown); tip(opener, '展开右侧栏', 'Ctrl+Alt+B');
    updateTracks();
    for (const tab of record.tabs) {
      let host = hosts.get(key(tab.id)); if (!host) { host = makeHost(tab); hosts.set(key(tab.id), host); }
      if (host.cell.parentElement !== grid) grid.append(host.cell);
      const floating = record.floats.find(item => item.tab === tab.id); const pane = paneOf(record, tab.id);
      const column = pane ? record.panes.indexOf(pane) : 0;
      const selected = !!floating || pane?.selected === tab.id; const shownHere = selected && (!!floating || shown);
      host.cell.hidden = !selected; host.cell.dataset.dockHost = floating ? 'float' : 'dock'; host.cell.classList.toggle('dock-floatingCell', !!floating);
      host.cell.style.gridColumn = String(column * 2 + 1); host.cell.style.gridRow = '1'; host.cell.style.order = String(floating ? record.floats.indexOf(floating) + 1 : 0);
      if (floating) delete host.cell.dataset.dockColumn; else host.cell.dataset.dockColumn = String(column);
      host.section.classList.toggle('dock-float', !!floating); host.section.classList.toggle('dock-pane', !floating); host.section.inert = !shownHere; host.section.ariaHidden = String(!shownHere);
      if (floating) { delete host.section.dataset.dockPane; host.section.dataset.dockFloat = tab.id; host.section.style.cssText = Object.entries(floatRect(floating.rect)).map(([name, value]) => `--howhow-dock-float-${name}:${value}px`).join(';'); }
      else { delete host.section.dataset.dockFloat; host.section.style.cssText = ''; if (selected && pane) host.section.dataset.dockPane = pane.id; else delete host.section.dataset.dockPane; host.section.dataset.dockColumn = String(column); }
      host.section.toggleAttribute('data-dock-pane-active', !floating && record.activePane === pane?.id); host.section.toggleAttribute('data-dock-float-active', !!floating && record.activePane === tab.id);
      if (host.resize) host.resize.hidden = !floating;
      if (selected) { if (floating) makeFloat(floating, host); else if (pane) makeStrip(pane, host); } else host.header.replaceChildren();
      if (selected || host.controller) content(host, tab);
    }
    const liveNavigators = new Set([...record.panes.map(pane => pane.id), ...record.floats.map(item => item.tab)].map(id => key('navigator:' + id)));
    for (const [name, entry] of navigators) {
      if (name.startsWith(key('navigator:')) && !liveNavigators.has(name)) {
        entry.browser?.dispose();
        navigators.delete(name);
      }
    }
    /** @type {Set<Element | undefined>} */
    const wanted = new Set(record.tabs.map(tab => hosts.get(key(tab.id))?.cell)); for (const child of [...grid.children]) if (!wanted.has(child)) child.remove();
    if (record.panes.length === 2) {
      const divider = element('div', 'dock-divider dock-tabLayoutDivider');
      divider.dataset.dockDivider = 'horizontal';
      divider.style.gridArea = '1 / 2';
      divider.addEventListener('pointerdown', startDivider);
      grid.append(divider);
    }
    assignLegacyIds(); persist();
  }
  /** @param {PointerEvent} event */
  function startDivider(event) {
    const source = event.currentTarget;
    if (event.button !== 0 || !(source instanceof HTMLElement)) return;
    event.preventDefault(); source.setPointerCapture(event.pointerId);
    const rect = grid.getBoundingClientRect();
    const panes = record.panes.slice();
    const [leftPane, rightPane] = panes;
    if (!leftPane || !rightPane) return;
    const saved = panes.map(pane => pane.share);
    /** @param {PointerEvent} event */
    const move = event => {
      const position = (event.clientX - rect.left) / rect.width;
      const fraction = Math.max(.2, Math.min(.8, position));
      leftPane.share = fraction;
      rightPane.share = 1 - fraction;
      updateTracks();
    };
    /** @param {PointerEvent} event */
    const end = event => {
      if (event.type === 'pointercancel' || event.type === 'lostpointercapture') panes.forEach((pane, index) => pane.share = saved[index] ?? pane.share);
      source.removeEventListener('pointermove', move);
      source.removeEventListener('pointerup', end);
      source.removeEventListener('pointercancel', end);
      source.removeEventListener('lostpointercapture', end);
      if (source.isConnected) draw();
    };
    source.addEventListener('pointermove', move); source.addEventListener('pointerup', end); source.addEventListener('pointercancel', end);
    source.addEventListener('lostpointercapture', end);
  }
  const drag = createRightbarDrag({
    grid, getSessionId: () => snapshot?.id, getLayout: () => record,
    sectionFor: id => hosts.get(key(id))?.section,
    bringToFront(id) {
      const at = record.floats.findIndex(item => item.tab === id);
      if (at < 0) return;
      record.floats.push(...record.floats.splice(at, 1));
      record.activePane = id;
      record.floats.forEach((item, index) => {
        const host = hosts.get(key(item.tab));
        if (host) host.cell.style.order = String(index + 1);
      });
    },
    titleFor: id => title(tabById(record, id) ?? {kind:'guide', reference:''}),
    splitAllowed, draw,
    commitDrop(current, event) {
      const target = current.target;
      if (target) { if (target.kind === 'strip') dock(current.tabId, target.paneId, target.index); else if (target.edge === 'center') dock(current.tabId, target.paneId); else split(target.paneId, target.edge, current.tabId); }
      else if (current.mode === 'tab') floating(current.tabId, { x: event.clientX - 80, y: event.clientY - 18, width: 380, height: 300 });
      else { const item = record.floats.find(item => item.tab === current.tabId); if (item && current.preview) item.rect = current.preview; draw(); }
    },
  });
  document.addEventListener('keydown', event => {
    if (event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
    if (event.key === 'Escape' && drag.cancel()) { event.preventDefault(); return; }
    if (event.repeat || document.querySelector('[data-menu-popup]') || !snapshot) return;
    const close = matchesShortcut(event, 'closeTab', 'Ctrl+Alt+W');
    const dialog = [...document.querySelectorAll('dialog:modal')].findLast(node => node instanceof HTMLDialogElement);
    if (dialog) {
      if (close) { event.preventDefault(); dialog.requestClose(); }
      return;
    }
    if (matchesShortcut(event, 'rightbar', 'Ctrl+Alt+B')) {
      event.preventDefault();
      if (record.view === 'expanded') collapse(!document.activeElement?.closest('[data-dock-float]'));
      else {
        record.view = 'expanded';
        draw();
        publish();
        focusWithoutRing(hosts.get(key(activePane()?.selected))?.section);
      }
      return;
    }
    if (matchesShortcut(event, 'terminal', terminalShortcut)) {
      event.preventDefault();
      void newTerminal(undefined, activePane()?.id);
      return;
    }
    const section = event.target instanceof Element ? event.target.closest('#rightbar [data-dock-pane], #rightbar [data-dock-float]') : null;
    if (!(section instanceof HTMLElement) || section.inert) return;
    const pane = record.panes.find(pane => pane.id === section.dataset.dockPane);
    const id = pane?.selected ?? section.dataset.dockFloat;
    if (!id) return;
    if (close) {
      if (!canClose(id)) return;
      event.preventDefault();
      remove(id);
    } else if (matchesShortcut(event, 'refresh', 'Ctrl+Alt+R')) {
      const controller = hosts.get(key(id))?.controller;
      if (!controller?.refresh) return;
      event.preventDefault();
      controller.refresh();
    } else if (pane && matchesShortcut(event, 'fullscreen', 'Ctrl+Alt+Enter')) {
      event.preventDefault();
      toggleFullscreen();
    } else if (pane && splitAllowed(pane) && matchesShortcut(event, 'split', 'Ctrl+\\')) {
      event.preventDefault();
      split(pane.id);
      focusWithoutRing(hosts.get(key(activePane()?.selected))?.section);
    }
  });
  opener.addEventListener('click', () => { if (!record) return; record.view = 'expanded'; ensureGuides(); draw(); publish(); });
  window.addEventListener('resize', () => { if (record) draw(); });
  return {
    /** @param {Session | null} next */
    openSession(next) {
      remember(); if (snapshot) for (const tab of record.tabs) { const host = hosts.get(key(tab.id)); host?.controller?.visible?.(false); if (host) host.wasVisible = false; host?.cell.remove(); }
      drag.reset();
      snapshot = next;
      if (next) {
        record = load(next.id);
        draw();
        publish();
      } else {
        record = emptyLayout();
        panel.removeAttribute('data-sidebar-right-open');
        panel.ariaHidden = 'true';
        panel.inert = true;
        opener.hidden = true;
        opener.disabled = true;
        onPresentation({ kind: 'collapsed' });
      }
    },
    /** @param {Session} next */
    update(next) { if (next.id !== snapshot?.id) return; snapshot = next; for (const tab of record.tabs) hosts.get(key(tab.id))?.controller?.update?.(next); },
    openTool: /** @param {string} id */ (id) => open('tool', id), openSummary: /** @param {string} id */ (id) => open('summary', id), openChanges: /** @param {string} [id] */ (id) => open('changes', id),
    /** @param {string} runId @param {string} [path] */
    openReview(runId, path) {
      open('review', runId);
      if (path !== undefined && snapshot) hosts.get(key(`review:${runId}`))?.controller?.selectReviewFile?.(path);
    },
    openFiles: (path='.') => open('files', path), openInfo: () => open('info'),
    searchFiles() {
      if (!record || !snapshot) return;
      const active = hosts.get(key(activeTab()))?.controller;
      if (activeTab() && visible(activeTab() ?? '') && active?.focusFileSearch) { active.focusFileSearch(); return; }
      open('files', '.');
      hosts.get(key('files:.'))?.controller?.focusSearch?.();
    },
    /** @param {{id:string,title:string | null}} terminal @param {string} [target] @param {string} [replaced] */
    openTerminal(terminal, target, replaced) {
      if (!snapshot) return;
      const previous = replaced ? tabById(record, replaced) : undefined;
      if (replaced && previous?.kind === 'terminal') {
        remember();
        const id = 'terminal:' + terminal.id;
        replaceTab(record, replaced, { id, kind: 'terminal', reference: terminal.id, ...(terminal.title === null ? {} : {title: terminal.title}), scrollTop: 0 });
        dispose(replaced);
        draw();
        publish();
        closeTerminal(previous.reference);
        return;
      }
      open('terminal', terminal.id, target);
      setTerminalTitle(snapshot.id, 'terminal:' + terminal.id, terminal.title);
    },
    terminalTitle: setTerminalTitle,
    /** @param {string} session @param {string} id */
    agentTerminalExit(session, id) {
      if (snapshot?.id === session) remove(id);
    },
    /**
     * @param {string | undefined} id
     * @param {number} [line]
     * @param {number} [endLine]
     */
    openFile(id, line, endLine) {
      open('file', id);
      if (line !== undefined && Number.isSafeInteger(line) && line > 0) {
        restores.delete(key(`file:${id}`));
        const last = endLine !== undefined && Number.isSafeInteger(endLine) && endLine > line ? endLine : line;
        void hosts.get(key(`file:${id}`))?.controller?.locate?.(line, last);
      }
    },
    /** @param {string} tabId @param {string} path */
    replaceFile(tabId, path) {
      if (!record || tabById(record, tabId)?.kind !== 'file') return;
      const id = `file:${path}`;
      if (tabById(record, id)) { open('file', path); return; }
      remember();
      /** @type {DockTab} */
      const replacement = { id, kind: 'file', reference: path, scrollTop: 0 };
      replaceTab(record, tabId, replacement);
      dispose(tabId);
      const host = makeHost(replacement);
      hosts.set(key(id), host);
      draw();
      publish();
      host.controller?.focusNavigator?.();
    },
    /** @param {string} id @param {string} [sessionId] */
    isVisible: (id, sessionId) => (!sessionId || sessionId === snapshot?.id) && visible(id),
    openGit: () => open('git', ''),
    isChangesVisible: () => record?.tabs.some(tab => tab.kind === 'changes' && visible(tab.id)),
    /** @param {string} id @param {string} sessionId */
    contentReady(id, sessionId) { if (sessionId === snapshot?.id) restore(id, true); }, collapse,
    /** @param {Geometry} next */
    layout(next) {
      geometry = next; panel.dataset.sidebarRightPanel = next.fullscreen ? 'fullscreen' : 'push';
      panel.style.setProperty('--howhow-sidebar-right-panel-width', next.fullscreen ? 'calc(100vw + 1px)' : `${next.rightWidth}px`); updateMode();
      for (const pane of record?.panes ?? []) {
        const button = hosts.get(key(pane.selected))?.header.querySelector('button[data-dock-split-button]');
        if (!(button instanceof HTMLButtonElement)) continue;
        button.disabled = !splitAllowed(pane);
        if (button.disabled) button.dataset.dockSplitBlocked = record.panes.length === 2 ? 'budget' : 'width'; else delete button.dataset.dockSplitBlocked;
        const label = button.disabled ? record.panes.length === 2 ? '已达两格上限' : '栏宽不足，拖宽侧边栏后再分栏' : '分栏';
        const control = button.parentElement;
        if (control) { control.tabIndex = button.disabled ? 0 : -1; tip(control, label, 'Ctrl+\\'); }
      }
    },
  };
}
