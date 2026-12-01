/** @typedef {import('../types/contracts.js').FileEntry} FileEntry */
/** @typedef {FileEntry & {children?:TreeEntry[]}} TreeEntry */
/** @typedef {{openFile:(path:string)=>void,reference?:(path:string,kind:FileEntry['kind'])=>void,
 * current?:string,folders?:Set<string>,onFolders?:()=>void}} FileBrowserOptions */
import * as wire from './contracts.js';
import { array, boolean, errorMessage, optional, shape, storedValue, string } from './validation.js';
import { element, icon, displayPath } from './dom.js';
import { request } from './api.js';
import { iconButton, menu, tip } from './popups.js';
import { uiStorage } from './ui-state.js';

const rulesFields = shape({ show_hidden:optional(boolean), respect_ignores:optional(boolean),
  exclusions:optional(array(string)), disabled_exclusions:optional(array(string)) });
const defaultExclusions = [
  '.git', '.hg', '.next', '.pnpm-store', '.svn', '.turbo', '.yarn', 'build', 'coverage', 'dist', 'node_modules',
  '.DS_Store', '.Spotlight-V100', '.Trashes', '.fseventsd', 'Thumbs.db', 'desktop.ini', '$RECYCLE.BIN', 'System Volume Information',
];

/** @param {{project:string,id:string}} session @param {FileBrowserOptions} options */
export function createFileBrowser(session, {openFile,reference,current,folders = new Set([]),onFolders}, initialPath='.') {
  const root=element('div','howhow-file-browser');const header=element('div','preview-header');const search=element('input','field-input');search.placeholder='搜索文件与文件夹';search.ariaLabel='搜索项目文件';
  const refresh=iconButton('refresh-outline','刷新文件树','right-iconButton');header.append(icon('folder-open',16),element('span','preview-path',displayPath(session.project)),refresh);
  const controls = element('div', 'howhow-file-search');
  const hidden = element('button', 'quiet', '显示隐藏项');
  const exclusions = element('button', 'quiet', '排除项');
  const clear = iconButton('close-outline', '清空搜索', 'right-iconButton');
  clear.hidden = true;
  controls.append(exclusions, search, hidden, clear);
  const key = 'howhow.file-navigator.rules.' + session.project;
  /** @type {{show_hidden:boolean,respect_ignores:boolean,exclusions:string[],disabled_exclusions:string[]}} */
  const options = { show_hidden:false, respect_ignores:true, exclusions:defaultExclusions, disabled_exclusions:[], ...storedValue(uiStorage.getItem(key), rulesFields) };
  function saveOptions() {
    uiStorage.setItem(key, JSON.stringify(options));
    hidden.ariaPressed = String(options.show_hidden);
    void reload();
  }
  hidden.ariaPressed = String(options.show_hidden);
  hidden.addEventListener('click', () => { options.show_hidden = !options.show_hidden; saveOptions(); });
  const rules = element('div', 'howhow-file-rules');
  rules.hidden = true;
  const ruleTitle = element('div', 'howhow-file-ruleHeader');
  const resetRules = element('button', 'quiet', '恢复默认');
  const closeRules = iconButton('close-outline', '关闭排除设置', 'right-iconButton');
  ruleTitle.append(element('strong', '', '排除文件和目录'), resetRules, closeRules);
  const ignore = element('input');
  ignore.type = 'checkbox';
  ignore.checked = options.respect_ignores;
  const ignoreLabel = element('label');
  ignoreLabel.append(ignore, '尊重忽略文件（.gitignore 等）');
  ignore.addEventListener('change', () => { options.respect_ignores = ignore.checked; saveOptions(); });
  const ruleInput = element('input', 'field-input');
  ruleInput.placeholder = ruleInput.ariaLabel = '添加排除规则';
  const ruleError = element('p', 'dialog-error');
  ruleError.role = 'alert';
  const ruleList = element('div', 'howhow-file-ruleList');
  rules.append(ruleTitle, ignoreLabel, ruleInput, ruleError, ruleList);
  function drawRules() {
    ruleList.replaceChildren();
    resetRules.hidden = options.disabled_exclusions.length === 0
      && JSON.stringify(options.exclusions) === JSON.stringify(defaultExclusions);
    for (const path of options.exclusions) {
      const row = element('div', 'howhow-file-rule');
      const field = element('input');
      field.type = 'checkbox';
      field.checked = !options.disabled_exclusions.includes(path);
      const label = element('label');
      label.append(field, document.createTextNode(path));
      field.addEventListener('change', () => {
        options.disabled_exclusions = options.disabled_exclusions.filter(value => value !== path);
        if (!field.checked) options.disabled_exclusions.push(path);
        resetRules.hidden = false;
        saveOptions();
      });
      const remove = iconButton('close-outline', `移除 ${path}`, 'right-iconButton');
      remove.addEventListener('click', () => {
        options.exclusions = options.exclusions.filter(value => value !== path);
        options.disabled_exclusions = options.disabled_exclusions.filter(value => value !== path);
        drawRules();
        saveOptions();
        ruleInput.focus();
      });
      row.append(label, remove);
      ruleList.append(row);
    }
  }
  ruleInput.addEventListener('keydown', event => {
    if (event.key !== 'Enter' || event.isComposing) return;
    event.preventDefault();
    const path = ruleInput.value.trim().replaceAll(String.fromCharCode(92), '/');
    if (options.exclusions.length >= 64 || new TextEncoder().encode(path).length > 256 || path.includes(':')
        || path.split('/').some(part => ['', '.', '..'].includes(part))) {
      ruleError.textContent = '请输入工作区相对路径或名称，最多 64 项。';
      return;
    }
    options.exclusions = [path, ...options.exclusions.filter(value => value !== path)];
    options.disabled_exclusions = options.disabled_exclusions.filter(value => value !== path);
    ruleInput.value = '';
    ruleError.textContent = '';
    drawRules();
    saveOptions();
  });
  resetRules.addEventListener('click', () => {
    options.exclusions = defaultExclusions;
    options.disabled_exclusions = [];
    drawRules();
    saveOptions();
    ruleInput.focus();
  });
  /** @param {boolean} open */
  function showRules(open, returnFocus = true) {
    rules.hidden = !open;
    exclusions.ariaExpanded = String(open);
    if (open) { drawRules(); ruleInput.focus(); }
    else if (returnFocus) exclusions.focus({ preventScroll: true });
  }
  exclusions.ariaExpanded = 'false';
  exclusions.addEventListener('click', () => showRules(rules.hidden === true));
  closeRules.addEventListener('click', () => showRules(false));
  root.addEventListener('focusout', event => {
    if (!rules.hidden && event.target instanceof Node && rules.contains(event.target) && event.relatedTarget instanceof Node
        && !rules.contains(event.relatedTarget) && event.relatedTarget !== exclusions) showRules(false, false);
  });
  const body = element('div', 'howhow-file-tree');
  body.role = 'tree';
  const results = element('div', 'howhow-file-tree');
  results.role = 'tree';
  results.hidden = true;
  const count = element('p', 'howhow-file-count detail-metadata');
  count.role = 'status';
  count.hidden = true;
  root.append(header, controls, rules, count, body, results);
  /** @type {WeakMap<HTMLElement,number>} */ const generations = new WeakMap([]);
  /** @type {Map<HTMLElement,{signature:string,path:string}>} */ const levels = new Map([]);
  let disposed = false;
  /** @type {number | undefined} */
  let timer;
  /** @type {HTMLElement | null | undefined} */
  let selected;
  /** @type {AbortController} */
  let searchRequest;
  /** @type {HTMLElement | undefined} */
  let searchScroll;
  let browsingTop = 0;
  /** @param {HTMLElement | null} row */
  function select(row) {
    selected?.classList.remove('workspace-selected');
    selected?.removeAttribute('aria-selected');
    selected = row;
    selected?.classList.add('workspace-selected');
    selected?.setAttribute('aria-selected', 'true');
  }
  /** @param {FileEntry[]} entries */
  function searchTree(entries) {
    /** @type {Map<string, TreeEntry & {children:TreeEntry[]}>} */ const nodes = new Map([]);
    /** @type {{children:TreeEntry[]}} */ const root = { children: [] };
    for (const entry of entries) {
      let parent = root;
      let path = '';
      for (const name of entry.path.split('/')) {
        path += (path ? '/' : '') + name;
        let node = nodes.get(path);
        if (!node) {
          node = { path, kind: path === entry.path ? entry.kind : 'directory', children: [] };
          nodes.set(path, node);
          parent.children.push(node);
        }
        parent = node;
      }
    }
    return root.children;
  }

  /** @param {HTMLElement} host @param {TreeEntry[]} entries @param {string} [query] @param {string|null} [focused]
   * @param {Map<string,HTMLElement>} [childrenByPath] @returns {Promise<void>[]}
   */
  function drawEntries(host, entries, query = '', focused, childrenByPath = new Map([])) {
    const sorted = entries.toSorted((a, b) =>
      Number(b.kind === 'directory') - Number(a.kind === 'directory') || a.path.localeCompare(b.path));
    /** @type {Promise<void>[]} */
    const descendants = [];
    for (const entry of sorted) {
      const row = element('div', 'howhow-file-row');
      row.role = 'treeitem';
      row.tabIndex = -1;
      row.dataset.path = entry.path;
      const name = entry.path.split('/').at(-1) ?? entry.path;
      const label = element('span', '', name);
      const matchText = (query.split('/').at(-1) ?? '').toLowerCase();
      if (matchText) {
        const matches = name.toLowerCase();
        /** @type {(HTMLElement | string)[]} */
        const parts = [];
        let start = 0;
        for (let match = matches.indexOf(matchText); match !== -1; match = matches.indexOf(matchText, start)) {
          parts.push(name.slice(start, match), element('mark', '', name.slice(match, match + matchText.length)));
          start = match + matchText.length;
        }
        label.replaceChildren(...parts, name.slice(start));
      }
      row.append(icon(entry.kind === 'directory' ? 'folder-close' : 'code-outline', 16), label);
      tip(row, entry.path);
      const children = childrenByPath.get(entry.path) ?? element('div', 'howhow-file-children');
      children.role = 'group';
      children.hidden = true;
      /** @param {boolean} open */
      async function expand(open) {
        children.hidden = !open;
        row.ariaExpanded = String(open);
        row.firstElementChild?.replaceWith(icon(open ? 'folder-open' : 'folder-close', 16));
        if (open && !query && !children.childElementCount) await load(children, entry.path);
      }
      const activate = () => {
        select(row);
        if (entry.kind !== 'directory') { openFile(entry.path); return; }
        const open = children.hidden === true;
        if (!query) {
          if (open) folders.add(entry.path);
          else folders.delete(entry.path);
          onFolders?.();
        }
        void expand(open);
      };
      row.addEventListener('click', activate);
      row.addEventListener('contextmenu', async event => {
        event.preventDefault();
        const directory = entry.kind === 'directory';
        const actions = directory ? systemFileActions(session.id, entry.path, body, true)
          : await fileApplicationActions(session.id, entry.path, body);
        if (!row.isConnected || row.closest('[hidden], [inert]')) return;
        menu(row, [
          { label: directory ? (children.hidden ? '展开目录' : '收起目录') : '打开文件', run: activate },
          { label: '添加到对话', run: () => reference?.(entry.path, entry.kind) },
          { label: '复制相对路径', run: () => navigator.clipboard.writeText(entry.path) },
          { separator: true }, ...actions,
        ], { point: { x: event.clientX, y: event.clientY } });
      });
      row.addEventListener('keydown', event => {
        if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); activate(); }
      });
      host.append(row, children);
      if (entry.path === current) {
        if (query) { row.classList.add('workspace-selected'); row.ariaSelected = 'true'; }
        else select(row);
      }
      if (entry.path === focused) { row.tabIndex = 0; row.focus({ preventScroll: true }); }
      if (entry.kind === 'directory') {
        if (query) {
          drawEntries(children, entry.children ?? [], query);
          if (entry.children?.length) void expand(true);
        } else if (folders.has(entry.path) || current?.startsWith(entry.path + '/')) descendants.push(expand(true));
      }
    }
    if (!host.querySelector('[tabindex="0"]')) host.querySelector('[role=treeitem]')?.setAttribute('tabindex', '0');
    return descendants;
  }

  /** @param {HTMLElement} host @param {string} path */
  async function load(host, path, quiet = false) {
    const own = (generations.get(host) ?? 0) + 1;
    generations.set(host, own);
    if (!host.childElementCount) host.append(element('p', 'detail-metadata', '正在读取…'));
    try {
      const result = await request(wire.fileList, '/api/sessions/' + session.id + '/files', {
        method: 'POST', body: { path, limit: 200, show_hidden: options.show_hidden },
      });
      if (disposed || generations.get(host) !== own || host !== body && !body.contains(host)) return;
      const signature = JSON.stringify([path, result.entries, result.complete]);
      if (levels.get(host)?.signature === signature) return;
      const active = document.activeElement;
      const focused = active && host.contains(active) ? active.getAttribute('data-path') : null;
      const childrenByPath = new Map([...host.children].flatMap(node => {
        const path = node.getAttribute('data-path'); const sibling = node.nextElementSibling;
        return path && sibling instanceof HTMLElement ? [[path, sibling]] : [];
      }));
      levels.set(host, { signature, path });
      host.replaceChildren();
      /** @type {Promise<void>[]} */
    const descendants = drawEntries(host, result.entries, '', focused, childrenByPath);
      if (!result.entries.length) host.append(element('p', 'detail-metadata', '此目录为空。'));
      if(!result.complete)host.append(element('p','detail-metadata','结果较多，请缩小搜索或展开具体目录。'));
      await Promise.all(descendants);
    }catch(error){if(disposed||generations.get(host)!==own||quiet)return;levels.delete(host);const retry=element('button','button-button button-outline button-sm','重试');retry.addEventListener('click',()=>{void load(host,path);});host.replaceChildren(element('p','dialog-error',errorMessage(error)),retry);}
  }
  const visibleRows = /** @param {HTMLElement} host */ (host) => [...host.querySelectorAll('[role=treeitem]')].filter(node => node instanceof HTMLElement).filter(node => !node.closest('[hidden]'));
  root.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey) return;
    if (event.key === 'Escape' && !rules.hidden) {
      event.preventDefault();
      event.stopPropagation();
      showRules(false);
      return;
    }
    if (event.key === 'Escape' && search.value) {
      event.preventDefault();
      event.stopPropagation();
      search.value = '';
      clearTimeout(timer);
      searchRequest?.abort();
      showSearch('');
      search.focus({ preventScroll: true });
      return;
    }
    const rows = visibleRows(results.hidden ? body : results);
    if (event.target === search) {
      if (event.key === 'ArrowDown' && rows.length) { event.preventDefault(); rows[0]?.focus(); }
      return;
    }
    const at = rows.findIndex(row => row === event.target);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: rows.length - 1 }[event.key];
    if (at < 0 || to === undefined) return;
    event.preventDefault();
    const next = to < 0 ? search : rows[Math.min(rows.length - 1, to)];
    rows.forEach(row => { row.tabIndex = row === next ? 0 : -1; });
    next?.focus();
  });

  /** @param {string} query */
  function showSearch(query) {
    clear.hidden = !query;
    if (query && results.hidden) {
      /** @type {HTMLElement | null} */
      let node = root;
      for (; node; node = node.parentElement) {
        if (/auto|scroll/.test(getComputedStyle(node).overflowY)) { searchScroll = node; break; }
      }
      browsingTop = searchScroll?.scrollTop ?? 0;
    }
    const wasSearching = !results.hidden;
    body.hidden = !!query;
    count.hidden = results.hidden = !query;
    if (!query && wasSearching) {
      results.replaceChildren();
      results.removeAttribute('aria-busy');
      count.textContent = '';
      select(body.querySelector(`div[data-path="${CSS.escape(current ?? '')}"]`));
      if (searchScroll) searchScroll.scrollTop = browsingTop;
    }
  }

  /** @param {string | undefined} query */
  async function find(query) {
    searchRequest?.abort();
    const { signal } = (searchRequest = new AbortController());
    results.setAttribute('aria-busy', 'true');
    count.textContent = '正在搜索…';
    try {
      const result = await request(wire.fileList, '/api/sessions/' + session.id + '/files', {
        method: 'POST', signal, body: {
          path: initialPath, query, limit: 200, show_hidden: options.show_hidden,
          respect_ignores: options.respect_ignores,
          exclusions: options.exclusions.filter(rule => !options.disabled_exclusions.includes(rule)),
        },
      });
      if (signal.aborted) return;
      results.replaceChildren();
      drawEntries(results, searchTree(result.entries), query);
      count.textContent = `找到 ${result.entries.length} 个结果`;
      if (!result.entries.length) results.append(element('p', 'detail-metadata', '没有匹配的文件或文件夹。'));
      if (!result.complete) results.append(element('p', 'detail-metadata', '结果可能不完整，请缩小搜索范围。'));
      if (searchScroll) searchScroll.scrollTop = 0;
    } catch (error) {
      if (signal.aborted) return;
      count.textContent = '搜索失败';
      const retry = element('button', 'button-button button-outline button-sm', '重试');
      retry.addEventListener('click', () => void find(query));
      results.replaceChildren(element('p', 'dialog-error', errorMessage(error)), retry);
    } finally {
      if (!signal.aborted) results.removeAttribute('aria-busy');
    }
  }

  async function reload(quiet = false) {
    const query = search.value.trim();
    if (query) { if (!quiet) await find(query); return; }
    await load(body, initialPath, quiet);
    for (const [host, entry] of [...levels]) {
      if (host === body) continue;
      if (!body.contains(host)) levels.delete(host);
      else if (!host.closest('[hidden]')) await load(host, entry.path, quiet);
    }
  }
  search.addEventListener('input', () => {
    clearTimeout(timer);
    searchRequest?.abort();
    const query = search.value.trim();
    showSearch(query);
    if (query) timer = setTimeout(() => void find(query), 150);
  });
  clear.addEventListener('click', () => {
    search.value = '';
    search.dispatchEvent(new Event('input'));
    search.focus({ preventScroll: true });
  });
  refresh.addEventListener('click', () => void reload());
  let refreshing = false;
  const updates = setInterval(async () => {
    if (refreshing || disposed || !root.isConnected || root.closest('[hidden], [inert]') || document.hidden) return;
    refreshing = true;
    try { await reload(true); } finally { refreshing = false; }
  }, 1800);
  const ready = load(body, initialPath);
  return {root, ready: () => ready, refresh: () => reload(), focusSearch: () => search.focus({ preventScroll: true }),
    /** @param {string} path */
    setCurrent(path) {
      current = path;
      select(body.querySelector(`div[data-path="${CSS.escape(path)}"]`));
      for (const row of results.querySelectorAll('[aria-selected]')) {
        row.classList.remove('workspace-selected');
        row.removeAttribute('aria-selected');
      }
      const match = results.querySelector(`[data-path="${CSS.escape(path)}"]`);
      if (match) { match.classList.add('workspace-selected'); match.ariaSelected = 'true'; }
    },
    focusCurrent() { (selected ?? search).focus({ preventScroll: true }); },
    dispose(){disposed=true;searchRequest?.abort();clearTimeout(timer);clearInterval(updates);levels.clear();}};
}

/** @param {string} session @param {string} path @param {HTMLElement | ((message:string)=>void)} status */
export function systemFileActions(session, path, status, directory = false) {
  /** @type {[string,string][]} */
  const actions = directory ? [['在资源管理器中打开', 'open']]
    : [['在应用中打开', 'open'], ['选择打开应用…', 'choose'], ['显示文件位置', 'reveal']];
  return actions.map(([label, action]) => nativeAction(session, path, status, label, action));
}

/** @param {string} session @param {string} path @param {HTMLElement | ((message:string)=>void)} status @param {string} label @param {string} action @param {string} [application] */
function nativeAction(session, path, status, label, action, application) {
  return {
    label,
    async run() {
      try {
        await request(wire.fileOpened, '/api/sessions/' + session + '/file-action', { method: 'POST', body: { action, path, application } });
      } catch (error) {
        if (typeof status === 'function') { status(errorMessage(error)); return; }
        const message = element('p', 'dialog-error', errorMessage(error));
        message.role = 'alert';
        status.prepend(message);
      }
    },
  };
}

/** @param {string} session @param {string} path @param {HTMLElement | ((message:string)=>void)} status */
export async function fileApplicationActions(session, path, status) {
  const defaults = systemFileActions(session, path, status);
  try {
    const result = await request(wire.fileApplications, '/api/sessions/' + session + '/file-apps', { method: 'POST', body: { path } });
    const apps = result.applications.map(app => nativeAction(session, path, status, app.label, 'application', app.id));
    return [...defaults.slice(0, 1), ...apps, ...defaults.slice(1)];
  } catch {
    return defaults;
  }
}
