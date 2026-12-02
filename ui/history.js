/** @typedef {{root: HTMLElement, header: HTMLDivElement, children: HTMLDivElement, folder: HTMLSpanElement,
 * arrow: SVGSVGElement, title: HTMLSpanElement, actions: HTMLSpanElement}} ProjectGroup */
/** @typedef {import('../types/contracts.js').SessionSummary} SessionSummary */
/** @typedef {import('../types/contracts.js').Navigation} Navigation */
/** @typedef {import('../types/contracts.js').SessionAction} SessionAction */
/** @typedef {import('../types/contracts.js').NavigationAction} NavigationAction */
/** @typedef {import('./popups.js').Point} Point */
/** @typedef {import('./popups.js').MenuItem} MenuItem */
/** @typedef {{ root: HTMLDivElement, title: HTMLSpanElement, item: SessionSummary,
 * update: (item: SessionSummary, now: number, depth: number) => void }} SessionRow */
/** @typedef {{ onOpen: (id: string) => void, getSessionId: () => string | undefined,
 * canRead: () => boolean, onAddProject: () => void, onNewChat: (project: string) => void,
 * onArchived?: (id: string) => void, onNavigation?: () => void,
 * notify: ReturnType<typeof import('./notices.js').createNotices> }} HistoryOptions */
import { delay, errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { matchesShortcut } from './preferences.js';
import { uiStorage } from './ui-state.js';
import { element, icon, setText, focusWithoutRing, displayPath, requiredElement } from './dom.js';
import { request } from './api.js';
import { formDialog } from './dialogs.js';
import { stateDot } from './commands.js';
import { iconButton, tip, menu, marquee, hoverCard } from './popups.js';

/**
 * @param {number} at
 * @param {number} now
 */
export function timeLabel(at, now) {
  const seconds = Math.max(0, now - at) / 1000;
  if (seconds < 60) return '刚刚';
  if (seconds < 3600) return `${Math.floor(seconds / 60)}分钟`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}小时`;
  if (seconds < 2592000) return `${Math.floor(seconds / 86400)}天`;
  if (seconds < 31536000) return `${Math.floor(seconds / 2592000)}个月`;
  return `${Math.floor(seconds / 31536000)}年`;
}
/** @returns {Navigation} */
const defaults = () => ({ version: 0, projects: [], project_created_ms: {}, project_names: {}, group_by: 'workspace', order_by: 'updated', archived_filter: 'default', collapsed: [], session_orders: {} });
const archivedHint = '已归档对话暂时无法查看，请取消归档后查看';
/** @param {SessionSummary} row */
const archived = row => row.navigation?.visibility === 'archived';
/** @param {SessionSummary} item @param {Navigation['archived_filter']} filter */
function matchesArchiveFilter(item, filter) {
  return filter === 'show' || (filter === 'only' ? archived(item) : !archived(item));
}
/** @param {SessionSummary} row */
const pinned = row => !!row.navigation?.pinned;
const basename = /** @param {string} path */ (path) => path.replace(/^\\\\\?\\/, '').split(/[\\/]/).filter(Boolean).at(-1) ?? path;
/** @param {Parameters<typeof iconButton>} args */
function rowButton(...args) {
  const button = iconButton(...args); button.firstElementChild?.setAttribute('width', '14'); button.firstElementChild?.setAttribute('height', '14'); return button;
}
/** @param {HTMLElement} host @param {Element[]} desired */
function reconcile(host, desired) {
  const keep = new Set(desired);
  desired.forEach((node, index) => { if (host.children[index] !== node) host.insertBefore(node, host.children[index] ?? null); });
  for (const child of [...host.children]) if (!keep.has(child)) child.remove();
}

/** @param {HistoryOptions} options */
export function createHistory({ onOpen, getSessionId, canRead, onAddProject, onNewChat, onArchived, onNavigation, notify }) {
  const host = requiredElement('#sessions'); const browser = requiredElement('#workspace-browser');
  const input = requiredElement('#session-search', HTMLInputElement); const searchBox = requiredElement('#session-search-box');
  /** @type {Map<string, SessionRow>} */ const rows = new Map([]);
  /** @type {Map<string, ProjectGroup>} */ const groups = new Map([]);
  /** @type {Map<string, string | null>} */ const seen = new Map([]);
  /** @type {Map<string, number>} */ const limits = new Map([]);
  /** @type {SessionSummary[]} */ let summaries = [];
  let navigation = defaults();
  let wide = true;
  /** @type {import('./layout.js').Geometry | undefined} */ let frameLayout;
  /** @type {{kind:'closed'} | {kind:'editing',query:string} | {kind:'loading', query:string}
   * | {kind:'results', query:string, hits:{session_id:string, snippet:string}[]}
   * | {kind:'failed', query:string, error:string}} */ let search = { kind: 'closed' };
  let searchSerial = 0;
  /** @type {number | undefined} */
  let timer;
  /** @type {Promise<unknown>} */
  let operations = Promise.resolve();
  /** @type {{id: string, key: string, pinned: boolean} | undefined} */ let dragged;
  /** @type {string | null | undefined} */ let draggedProject;
  /** @type {Set<string>} */ const deferredReads = new Set([]);
  const projectTitle=/** @param {string} path */ (path)=>path==='$ungrouped'?'未分组':navigation.project_names?.[path]??basename(path);
  /** @param {string} project */
  const groupKey=project=>navigation.group_by==='flat'?'$flat':navigation.projects.includes(project)?project:'$ungrouped';
  const run = /** @param {() => unknown} action */ (action) => { operations = operations.then(action).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error))); return operations; };
  /** @param {NavigationAction} action */
  const saveNavigation = async action => { navigation = await request(wire.navigation, '/api/navigation', { method: 'POST', body: action }); render(); onNavigation?.(); };
  /** @param {NavigationAction} action */
  const nav = action => run(() => saveNavigation(action));
  /** @param {string} id @param {SessionAction} action */
  async function changeSession(id, action, stopped = false) {
    const result = await request(wire.session, `/api/sessions/${id}/navigation`, { method: 'POST', body: action }); observe(result.summary);
    if (action.action === 'archive') {
      onArchived?.(id);
      notify(stopped ? '已停止并归档，可' : '会话已归档，可', {
        key: `archive:${id}`, tone: 'success', persistent: false, hold: 6000,
        actions: [
          { label: '撤销', run: () => change(id, { action: 'restore' }) },
          {
            prefix: '或', label: '筛选已归档会话',
            when: () => navigation.archived_filter === 'default',
            run: () => setArchivedFilter('show'),
          },
        ],
      });
    } else if (action.action === 'restore') {
      notify.dismiss(`archive:${id}`);
    }
  }
  /** @param {string} id @param {SessionAction} action */
  const change = (id, action) => run(() => changeSession(id, action));

  /** @param {Navigation['archived_filter']} archivedFilter */
  function setArchivedFilter(archivedFilter) {
    return run(async () => {
      await saveNavigation({
        action: 'view', group_by: navigation.group_by, order_by: navigation.order_by,
        archived_filter: archivedFilter,
      });
      if (search.kind !== 'closed' && input.value.trim()) performSearch();
    });
  }
  /** @param {string} id */
  function seenRun(id) {
    if (!seen.has(id)) { try { seen.set(id, uiStorage.getItem(`howhow.seen.${id}`)); if(seen.get(id)?.startsWith('unread:'))deferredReads.add(id); } catch { seen.set(id, null); } }
    return seen.get(id);
  }
  function acknowledge() {
    const item = summaries.find(item => item.id === getSessionId());
    if (!item || archived(item) || item.status?.kind !== 'finished' || !canRead() || document.visibilityState !== 'visible' || !document.hasFocus()) return;
    if (item.navigation?.reading?.run_id === item.status.run_id || seenRun(item.id) === item.status.run_id || deferredReads.has(item.id)) return;
    seen.set(item.id, item.status.run_id);
    void change(item.id, { action: 'read', run_id: item.status.run_id, read: true, manual: false });
  }
  /** @param {SessionSummary} item */
  function isRead(item) {
    const state = item.navigation?.reading;
    const runId = 'run_id' in item.status ? item.status.run_id : undefined;
    return state && state.run_id === runId ? state.read : seenRun(item.id) === runId;
  }
  /** @param {SessionSummary} item */
  function presentation(item) {
    const status = item.status ?? { kind: 'idle' };
    if (status.kind === 'awaiting_approval') return { dot: 'warning', label: '等待审批', trailing: '待审批' };
    if (status.kind === 'running') return { dot: 'ongoing', label: '运行中' };
    if (status.kind === 'finished' && !archived(item) && !isRead(item)) return {
      dot: status.outcome === 'failed' ? 'error' : 'done', label: status.outcome === 'failed' ? '处理失败，未读' : '已完成，未读',
    };
    return { dot: 'idle', label: '空闲' };
  }
  /** @param {SessionSummary} item */
  function open(item) {
    if (archived(item)) { notify(archivedHint, { persistent: false }); return; }
    seenRun(item.id); deferredReads.delete(item.id);
    if (item.status?.kind === 'finished' && item.navigation?.reading?.read === false) {
      void change(item.id, { action: 'read', run_id: item.status.run_id, read: true, manual: true });
    }
    if (search.kind !== 'closed') {
      searchSerial++; clearTimeout(timer); search = { kind: 'closed' }; input.value = ''; render();
      const path = item.project.toLowerCase().replaceAll('\\', '/');
      const ancestors = navigation.collapsed.filter(project => path === project.toLowerCase().replaceAll('\\', '/') || path.startsWith(project.toLowerCase().replaceAll('\\', '/').replace(/\/$/, '') + '/'));
      if (ancestors.length) { void Promise.all(ancestors.map(project => nav({ action: 'collapse', project, collapsed: false }))).then(() => onOpen(item.id)); return; }
    }
    onOpen(item.id);
  }
  const dialog = formDialog;
  /** @param {SessionSummary} item */
  function rename(item) {
    dialog('重命名对话', form => { const field = element('input','browser-renameInput');field.ariaLabel='会话名称'; field.value = item.title; field.maxLength = 160; field.required = true; form.append(field); return field; },
      async field => { const result = await request(wire.session, `/api/sessions/${item.id}/navigation`, { method: 'POST', body: { action: 'rename', title: field.value } }); observe(result.summary); });
  }
  /** @param {SessionSummary} item */
  function archive(item) {
    const { status } = item;
    if (status.kind !== 'running' && status.kind !== 'awaiting_approval') { void change(item.id, { action: 'archive' }); return; }
    dialog('停止并归档此会话？', form => {
      form.append(element('p', '', `“${item.title}”仍有正在进行的工作。归档会先停止这些工作。之后可在侧栏筛选“全部对话（显示已归档）”中恢复会话。`));
    }, async () => {
      await request(wire.stoppedRun, `/api/runs/${status.run_id}/stop`, { method: 'POST' });
      const deadline = Date.now() + 30000;
      while (Date.now() < deadline) {
        const current = await request(wire.session, `/api/sessions/${item.id}`);
        if (current.runs.at(-1)?.state.kind === 'finished') {
          await changeSession(item.id, { action: 'archive' }, true); return;
        }
        await delay(100);
      }
      throw new Error('停止尚未确认，对话仍未归档。');
    }, '停止并归档');
  }
  /** @param {SessionRow} entry @param {HTMLElement} anchor @param {Point} [point] @param {MenuItem[]} [extraItems] */
  function rowMenu(entry, anchor, point, extraItems = []) {
    const item = entry.item; const items = archived(item) ? [{label:'重命名',icon:'edit-outline',run:()=>rename(item)}, {label:'复制会话 ID',icon:'copy-outline',run:()=>navigator.clipboard.writeText(item.id).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)))}, { separator: true }, { label: '取消归档', icon: 'unarchive-outline', run: () => change(item.id, { action: 'restore' }) }] : [
      { label: '重命名', icon: 'edit-outline', run: () => rename(item) },
      { label: pinned(item) ? '取消置顶' : '置顶', icon: 'pin-outline', run: () => change(item.id, { action: 'pin', pinned: !pinned(item) }) },
      {label:isRead(item)?'标为未读':'标为已读', disabled:item.status?.kind!=='finished', run(){
        if ('run_id' in item.status) void change(item.id, { action: 'read', run_id: item.status.run_id, read: !isRead(item), manual: true });
      }},
      {label:'复制会话 ID',icon:'copy-outline',run:()=>navigator.clipboard.writeText(item.id).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)))},
      {label:'在新对话中分支',icon:'branch-outline',run:async()=>{try{const child=await request(wire.session, `/api/sessions/${item.id}/fork`,{method:'POST',body:{}});onOpen(child.id);}catch(error){notify(errorMessage(error));}}},
      { separator: true }, { label: '归档会话', icon: 'archive-outline', run: () => archive(item) },
    ];
    entry.root.classList.add('workspace-menuOpen');
    menu(anchor, [...extraItems, ...(extraItems.length ? [{ separator: true }] : []), ...items], { point, onClose() { entry.root.classList.remove('workspace-menuOpen'); delete entry.title.dataset.marquee; } });
  }
  /** @param {SessionRow} entry */
  function bindDrag(entry) {
    entry.root.addEventListener('dragstart', event => {
      if (archived(entry.item) || entry.item.blank || search.kind !== 'closed') { event.preventDefault(); return; }
      dragged = { id: entry.item.id, key: groupKey(entry.item.project), pinned: pinned(entry.item) };
      if (!event.dataTransfer) return;
      event.dataTransfer.effectAllowed = 'move'; event.dataTransfer.setData('application/x-howhow-session', entry.item.id);
    });
    entry.root.addEventListener('dragover', event => {
      if (!dragged || archived(entry.item) || dragged.id === entry.item.id || dragged.pinned !== pinned(entry.item)
          || dragged.key !== groupKey(entry.item.project)) return;
      event.preventDefault(); if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
      const after = event.clientY > entry.root.getBoundingClientRect().top + 16;
      entry.root.classList.toggle('workspace-dropBefore', !after); entry.root.classList.toggle('workspace-dropAfter', after);
    });
    const clear = () => entry.root.classList.remove('workspace-dropBefore', 'workspace-dropAfter');
    entry.root.addEventListener('dragleave', clear); entry.root.addEventListener('dragend', () => { dragged = undefined; clear(); });
    entry.root.addEventListener('drop', event => {
      if (!dragged || !(entry.root.classList.contains('workspace-dropBefore') || entry.root.classList.contains('workspace-dropAfter'))) return;
      event.preventDefault(); const key = groupKey(entry.item.project);
      const movingId = dragged.id;
      const order = ordered(summaries.filter(item => groupKey(item.project) === key), key).map(item => item.id).filter(id => id !== movingId);
      order.splice(order.indexOf(entry.item.id) + Number(entry.root.classList.contains('workspace-dropAfter')), 0, dragged.id);
      dragged = undefined; clear(); void nav({ action: 'reorder', key, order });
    });
  }
  /** @param {SessionSummary} item */
  function makeRow(item) {
    const root = element('div', 'workspace-sessionRow'); root.role = 'treeitem'; root.tabIndex = 0; root.dataset.sessionId = item.id; root.dataset.rowKey = `session:${item.id}`;
    const slot = element('span', 'workspace-slot'); const title = element('span', 'workspace-title', item.title); const titleText = marquee(root, title);
    const resting = element('span', 'workspace-rowResting'); const time = element('span', 'workspace-time workspace-timestamp'); resting.append(time);
    const actions = element('span', 'workspace-rowActions'); const more = rowButton('ellipsis-outline', '更多操作', 'workspace-iconButton');
    const quick = element('span', 'workspace-rowQuickActions'); const archiveButton = rowButton('archive-outline', '归档', 'workspace-iconButton');
    quick.append(archiveButton); actions.append(more, quick); root.append(slot, title, resting, actions);
    const entry = { root, title, item, update };
    root.addEventListener('click', () => open(entry.item));
    root.addEventListener('keydown', event => {
      if (event.target !== root || event.isComposing) return;
      if (['Enter', ' '].includes(event.key) && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) { event.preventDefault(); open(entry.item); }
      if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) { event.preventDefault(); rowMenu(entry, more); }
    });
    root.addEventListener('contextmenu', event => { if (entry.item.blank) return; event.preventDefault(); rowMenu(entry, more, { x: event.clientX, y: event.clientY }); });
    let renameArmed = false;
    title.addEventListener('mousedown', event => { if (event.detail === 1) { renameArmed = true; window.addEventListener('blur', () => { renameArmed = false; }, { once: true }); } });
    title.addEventListener('dblclick', event => { if (renameArmed && !entry.item.blank) { renameArmed = false; event.stopPropagation(); rename(entry.item); } });
    more.addEventListener('click', event => { event.stopPropagation(); rowMenu(entry, more); });
    archiveButton.addEventListener('click', event => { event.stopPropagation(); if (archived(entry.item)) void change(entry.item.id, { action: 'restore' }); else archive(entry.item); });
    hoverCard(root, () => {
      const info = element('div', 'workspace-hoverContent'); const item = entry.item;
      info.append(element('div', 'workspace-hoverTitle', item.title), element('div', 'workspace-hoverPath', displayPath(item.project)));
      if (item.updated_ms) { const label = timeLabel(item.updated_ms, Date.now()); info.append(element('div', 'workspace-hoverTime', label === '刚刚' ? label : `${label}前`)); }
      const state = presentation(item);
      if (!archived(item) || state.dot !== 'idle') {
        const status = element('div', 'workspace-hoverStatus');
        status.append(stateDot(state.dot), element('span', '', state.label));
        info.append(status);
      }
      if (archived(item)) { const status = element('div', 'workspace-hoverStatus workspace-hoverArchived'); status.append(icon('archive-outline', 14), element('span', '', '已归档')); info.append(status); }
      info.tabIndex = 0; info.setAttribute('role', 'button'); info.ariaLabel = '复制标题';
      const copy = () => navigator.clipboard.writeText(item.title).then(() => { info.textContent = '已复制'; }).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error)));
      info.addEventListener('click', copy); info.addEventListener('keydown', event => { if (['Enter', ' '].includes(event.key)) { event.preventDefault(); void copy(); } }); return info;
    });
    bindDrag(entry);
    /** @param {SessionSummary} next @param {number} now @param {number} depth */
    function update(next, now, depth) {
      entry.item = next; const status = presentation(next); const selected = next.id === getSessionId();
      root.classList.toggle('workspace-selected', selected); root.classList.toggle('workspace-archived', archived(next)); root.ariaSelected = String(selected);
      root.dataset.status = archived(next) ? 'idle' : status.dot; root.ariaDescription = archived(next) ? archivedHint : status.label;
      root.style.setProperty('--howhow-workspace-indent', `${depth * 16}px`); root.draggable = !next.blank && !archived(next) && search.kind === 'closed';
      setText(titleText, next.title); actions.hidden = next.blank;
      const nextDot = next.blank || archived(next) ? 'idle' : status.dot;
      const currentDot = slot.firstElementChild?.getAttribute('data-state') ?? 'idle';
      if (currentDot !== nextDot) {
        if (nextDot === 'idle') {
          slot.replaceChildren();
        } else {
          slot.replaceChildren(stateDot(nextDot));
        }
      }
      setText(time, status.trailing ?? (next.blank || !next.updated_ms ? '' : timeLabel(next.updated_ms, now))); time.hidden = next.blank;
      time.classList.toggle('workspace-timestamp', !status.trailing);
      resting.querySelector('.workspace-pinIndicator')?.remove();
      if (pinned(next) && !archived(next)) { const pin = element('span', 'workspace-pinIndicator'); pin.ariaLabel = '已置顶'; pin.append(icon('pin-fill', 12)); resting.append(pin); }
      tip(archiveButton, archived(next) ? '取消归档' : '归档'); archiveButton.ariaLabel = archived(next) ? '取消归档' : '归档会话';
      const glyph = archived(next) ? 'unarchive-outline' : 'archive-outline'; if (archiveButton.dataset.glyph !== glyph) { archiveButton.dataset.glyph = glyph; archiveButton.replaceChildren(icon(glyph, 14)); }
    }
    return entry;
  }
  /** @param {SessionSummary[]} items @param {string} key */
  function ordered(items, key) {
    const manual = navigation.session_orders[key] ?? [];
    return items.toSorted((a, b) => {
      if (a.blank && a.id === getSessionId()) return -1; if (b.blank && b.id === getSessionId()) return 1;
      if (pinned(a) !== pinned(b)) return Number(pinned(b)) - Number(pinned(a));
      if (navigation.order_by === 'manual') {
        const ai = manual.indexOf(a.id); const bi = manual.indexOf(b.id);
        if (ai >= 0 || bi >= 0) return (ai < 0 ? manual.length : ai) - (bi < 0 ? manual.length : bi);
      }
      return (b.updated_ms ?? 0) - (a.updated_ms ?? 0) || a.id.localeCompare(b.id);
    });
  }
  /** @param {SessionSummary} item */
  const allowed = item => (!item.blank || item.id === getSessionId())
    && matchesArchiveFilter(item, navigation.archived_filter);
  /** @param {SessionSummary[]} items @param {string} key @param {number} depth @param {number} now */
  function rowNodes(items, key, depth, now) {
    const visible = ordered(items.filter(allowed), key); const limit = limits.get(key) ?? 5;
    let index = 0; let baseline = 5;
    for (const item of visible) { if (item.blank) continue; index++; if (index <= 50 && (item.id === getSessionId() || !archived(item) && presentation(item).dot !== 'idle')) baseline = Math.max(baseline, index); }
    const count = Math.max(limit, baseline); limits.set(key, count); let shown = 0;
    /** @type {HTMLElement[]} */
    const nodes = visible.filter(item => item.blank || ++shown <= count).map(item => { const entry = rows.get(item.id) ?? makeRow(item); rows.set(item.id, entry); entry.update(item, now, depth); return entry.root; });
    if (index > baseline) {
      const expanded = count > baseline;
      const more = element('button', 'browser-sessionOverflowButton', expanded ? '收起' : `展开其余 ${index - count} 个会话`); more.ariaExpanded = String(expanded);
      more.addEventListener('click', () => { limits.set(key, expanded ? baseline : Math.min(index, count + 5)); render(); }); nodes.push(more);
    } return nodes;
  }
  /** @param {string} project */
  function group(project) {
    const existing = groups.get(project);
    if (existing) return existing;
    const root = element('section', 'browser-groupSection'); root.dataset.project = project;
    const header = element('div', 'workspace-projectRow'); header.role = 'treeitem'; header.tabIndex = 0;
    const folder = element('span', 'workspace-slot workspace-folder'); const chevron = element('span', 'workspace-slot workspace-chevron');
    const arrow = icon('triangle-right-fill', 14); arrow.classList.add('workspace-arrow'); chevron.append(arrow);
    const text = element('span', 'workspace-projectText'); const title=element('span','workspace-title',projectTitle(project));text.append(title);
    const actions = element('span', 'workspace-rowActions'); const more = rowButton('ellipsis-outline', '工作区操作', 'workspace-iconButton');
    const create = rowButton('new-chat-outline', '新对话', 'workspace-iconButton', 'Ctrl+N'); actions.append(more, create);
    header.append(folder, chevron, text, actions); const children = element('div', 'browser-flatList'); children.role = 'group'; root.append(header, children);
    const toggle = () => nav({ action: 'collapse', project, collapsed: !navigation.collapsed.includes(project) });
    header.addEventListener('click', toggle); header.addEventListener('keydown', event => { if (event.target === header && ['Enter', ' ', 'ArrowLeft', 'ArrowRight'].includes(event.key)) { event.preventDefault(); if (event.key === 'ArrowLeft') void nav({ action: 'collapse', project, collapsed: true }); else if (event.key === 'ArrowRight') void nav({ action: 'collapse', project, collapsed: false }); else void toggle(); } });
    const start=async()=>{if(navigation.collapsed.includes(project))await nav({action:'collapse',project,collapsed:false});onNewChat(project);};
    create.addEventListener('click',event=>{event.stopPropagation();void start();});
    /** @param {HTMLElement} anchor @param {Point} [point] */
    const projectMenu=(anchor, point)=>menu(anchor,[
      {label:'新对话',icon:'new-chat-outline',run:start},
      {label:'重命名工作区',icon:'edit-outline',run:()=>dialog('重命名工作区',form=>{const field=element('input','browser-renameInput');field.ariaLabel='工作区名称';field.value=projectTitle(project);field.required=true;field.maxLength=160;form.append(field);return field;},field=>saveNavigation({action:'rename_project',project,title:field.value}),'重命名')},
      {label:'复制路径',icon:'copy-outline',run:()=>navigator.clipboard.writeText(displayPath(project)).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)))},
      {separator:true},{label:'移除工作区',icon:'trash-outline',run:()=>dialog('移除工作区',form=>form.append(element('p','',`将“${projectTitle(project)}”移出列表。文件夹与会话记录会保留，其会话显示在“未分组”下。`)),()=>saveNavigation({action:'remove_project',project}),'移除工作区')},
    ],{point});
    more.addEventListener('click',event=>{event.stopPropagation();projectMenu(more);});
    header.addEventListener('contextmenu',event=>{if(project==='$ungrouped')return;event.preventDefault();projectMenu(more,{x:event.clientX,y:event.clientY});});
    header.addEventListener('keydown',event=>{if(event.target===header&&(event.key==='ContextMenu'||event.shiftKey&&event.key==='F10')&&project!=='$ungrouped'){event.preventDefault();projectMenu(more);}});
    header.draggable=project!=='$ungrouped';
    header.addEventListener('dragstart',event=>{event.stopPropagation();if (!event.dataTransfer) return;draggedProject=project;event.dataTransfer.setData('application/x-howhow-workspace',project);event.dataTransfer.effectAllowed='move';});
    header.addEventListener('dragover',event=>{if(draggedProject&&draggedProject!==project&&project!=='$ungrouped'){event.preventDefault();header.classList.add('workspace-dropBefore');}});
    const clearDrag=()=>{header.classList.remove('workspace-dropBefore');};header.addEventListener('dragleave',clearDrag);header.addEventListener('dragend',()=>{draggedProject=null;clearDrag();});
    header.addEventListener('drop',event=>{if(!draggedProject||project==='$ungrouped')return;event.preventDefault();const order=navigation.projects.filter(path=>path!==draggedProject);order.splice(order.indexOf(project),0,draggedProject);draggedProject=null;clearDrag();void nav({action:'reorder_projects',order});});
    if (project !== '$ungrouped') hoverCard(header, () => { const info = element('div', 'workspace-hoverContent'); info.append(element('div', 'workspace-hoverTitle', projectTitle(project)), element('div', 'workspace-hoverPath', displayPath(project))); const at = navigation.project_created_ms?.[project]; if (at) { const date = new Date(at); const pad = /** @param {number} value */ (value) => String(value).padStart(2, '0'); info.append(element('div', 'workspace-hoverTime', `创建于 ${date.getFullYear()}年${date.getMonth()+1}月${date.getDate()}日 ${pad(date.getHours())}:${pad(date.getMinutes())}`)); } return info; });
    const value = { root, header, children, folder, arrow, title, actions };if(project==='$ungrouped')actions.hidden=true; groups.set(project, value); return value;
  }
  function render() {
    acknowledge();
    notify.updateActions();
    const now = Date.now();
    browser.dataset.groupBy = navigation.group_by; browser.dataset.orderBy = navigation.order_by; browser.dataset.archivedFilter = navigation.archived_filter;
    const editing = search.kind !== 'closed';
    host.classList.toggle('browser-flatList', navigation.group_by === 'flat' && !editing); host.classList.toggle('browser-searchTree', editing);
    browser.classList.toggle('browser-rail', !wide); requiredElement('#session-view-options', HTMLButtonElement).hidden = !wide;
    const searchSlot = requiredElement('#session-search-slot'); searchSlot.hidden = !wide;
    if (wide && searchBox.parentElement !== searchSlot) searchSlot.append(searchBox);
    if (!wide && searchBox.parentElement !== browser) requiredElement('#workspace-header').after(searchBox);
    setText(requiredElement('#workspace-heading'), navigation.group_by === 'flat' ? '会话' : '工作区');
    requiredElement('#workspace-heading').hidden = !wide;
    requiredElement('#workspace-heading').classList.toggle('browser-sectionLabelHidden', editing);
    requiredElement('#session-search-slot').classList.toggle('browser-searchSlotExpanded', editing);
    requiredElement('#workspace-actions').classList.toggle('browser-headerActionsHidden', editing && wide);
    searchBox.classList.toggle('browser-searchExpanded', editing && wide);
    const searchIcon = document.querySelector('#session-search-toggle svg'); if (searchIcon) { searchIcon.setAttribute('width', String(wide ? editing ? 11 : 14 : 18)); searchIcon.setAttribute('height', String(wide ? editing ? 11 : 14 : 18)); }
    const addIcon = document.querySelector('#add-workspace svg'); if (addIcon) { addIcon.setAttribute('width', String(wide ? 16 : 18)); addIcon.setAttribute('height', String(wide ? 16 : 18)); }
    input.tabIndex = editing && wide ? 0 : -1; input.disabled = !wide;
    requiredElement('#session-search-clear', HTMLButtonElement).hidden = !editing || !wide;
    if (!wide) return;
    /** @type {HTMLElement[]} */
    let nodes;
    if (editing && input.value.trim()) {
      const hits = search.kind === 'results' ? search.hits : [];
      nodes = hits.flatMap(hit => {
        const item = summaries.find(item => item.id === hit.session_id);
        if (!item || !matchesArchiveFilter(item, navigation.archived_filter)) return [];
        const root = element('div', `workspace-searchResultRow${archived(item) ? ' workspace-archived' : ''}${item.id === getSessionId() ? ' workspace-selected' : ''}`); root.role = 'treeitem'; root.tabIndex = 0; root.dataset.sessionId = item.id;
        if (archived(item)) root.ariaDescription = archivedHint;
        const heading = element('span', 'workspace-searchResultHeading'); const slot = element('span', 'workspace-slot'); if (!archived(item) && presentation(item).dot !== 'idle') slot.append(stateDot(presentation(item).dot));
        heading.append(slot, element('span', 'workspace-searchResultTitle', item.title));
        if (archived(item)) { const restore = rowButton('unarchive-outline', '取消归档', 'workspace-iconButton'); restore.addEventListener('click', event => { event.stopPropagation(); void change(item.id, { action: 'restore' }); }); const actions = element('span', 'workspace-rowActions'); actions.append(restore); heading.append(actions); }
        const meta = element('span', 'workspace-searchResultMeta'); meta.append(element('span', 'workspace-searchResultWorkspace', basename(item.project)), element('span', 'workspace-searchResultSnippet', hit.snippet)); root.append(heading, meta);
        root.addEventListener('click', () => open(item)); root.addEventListener('keydown', event => { if (event.target === root && ['Enter', ' '].includes(event.key) && !event.isComposing) { event.preventDefault(); open(item); } }); return [root];
      });
      if (!nodes.length) nodes.push(element('p', 'browser-searchStatus', search.kind === 'loading' ? '正在搜索…' : search.kind === 'failed' ? search.error : '没有匹配的对话'));
    } else if (navigation.group_by === 'flat') nodes = rowNodes(summaries, '$flat', 0, now);
    else {
      /** @type {string[]} */
      const projects = [...navigation.projects]
        .filter(project => navigation.archived_filter !== 'only' || summaries.some(item => item.project === project && archived(item)));
      /** @type {Map<string,string>} */
      const parents = new Map([]);
      if (navigation.group_by === 'workspace_tree') for (const project of projects) {
        const prefix = project.toLowerCase().replaceAll('\\', '/');
        const parent = projects.filter(other => other !== project && prefix.startsWith(other.toLowerCase().replaceAll('\\', '/').replace(/\/$/, '') + '/')).toSorted((a, b) => b.length - a.length)[0]; if (parent !== undefined) parents.set(project, parent);
      }
      /** @param {string} project @param {number} depth @returns {HTMLElement} */
      const build = (project, depth) => {
        const entry = group(project);setText(entry.title,projectTitle(project)); const collapsed = navigation.collapsed.includes(project);
        entry.header.ariaExpanded = String(!collapsed); entry.header.style.setProperty('--howhow-workspace-indent', `${depth * 16}px`);
        entry.folder.replaceChildren(icon(collapsed ? 'folder-close' : 'folder-open', 16)); entry.arrow.classList.toggle('workspace-arrowOpen', !collapsed);
        entry.folder.classList.toggle('workspace-folderActive', summaries.some(item => item.id === getSessionId() && item.project === project));
        const children = [...rowNodes(summaries.filter(item => item.project === project), project, depth, now), ...projects.filter(child => parents.get(child) === project).map(child => build(child, depth + 1))];
        reconcile(entry.children, children); entry.children.hidden = collapsed; return entry.root;
      };
      nodes = projects.filter(project => !parents.get(project)).map(project => build(project, 0));
      const ungrouped=summaries.filter(item=>!navigation.projects.includes(item.project));if(ungrouped.some(allowed)){const entry=group('$ungrouped');reconcile(entry.children,rowNodes(ungrouped,'$ungrouped',0,now));entry.children.hidden=navigation.collapsed.includes('$ungrouped');entry.header.ariaExpanded=String(!entry.children.hidden);entry.folder.replaceChildren(icon(entry.children.hidden ? 'folder-close' : 'folder-open',16));entry.arrow.classList.toggle('workspace-arrowOpen',!entry.children.hidden);nodes.push(entry.root);}
    }
    if (!nodes.length) nodes.push(element('p', 'browser-empty', navigation.archived_filter === 'only' ? '还没有已归档的对话' : '还没有对话'));
    reconcile(host, nodes);
  }
  /** @param {EventTarget | null} anchor */
  /** @param {HTMLElement} anchor */
  function viewOptions(anchor) {
    /** @param {'group_by' | 'order_by' | 'archived_filter'} key @param {string} value */
    const choose = (key, value) => nav({ action: 'view', group_by: navigation.group_by, order_by: navigation.order_by, archived_filter: navigation.archived_filter, [key]: value });
    menu(anchor, [
      { heading: '分组方式' }, .../** @type {const} */ ([['workspace', '按工作区', 'folder-close'], ['workspace_tree', '按工作区树', 'workspace-tree-outline'], ['flat', '单列表', 'flat-list-outline']]).map(([value, label, glyph]) => ({ label, icon: glyph, checked: navigation.group_by === value, run: () => choose('group_by', value) })),
      { separator: true }, { heading: '排序方式' }, .../** @type {const} */ ([['manual', '手动排序', 'chevrons-up-down-outline'], ['updated', '最近更新', 'clock-outline']]).map(([value, label, glyph]) => ({ label, icon: glyph, checked: navigation.order_by === value, run: () => choose('order_by', value) })),
      { separator: true }, { heading: '筛选会话' }, .../** @type {const} */ ([['default', '隐藏已归档', 'archive-off-outline'], ['show', '全部对话（显示已归档）', 'queue-outline'], ['only', '仅显示已归档', 'archive-check-outline']]).map(([value, label, glyph]) => ({ label, icon: glyph, checked: navigation.archived_filter === value, run: () => setArchivedFilter(value) })),
    ], { className: 'browser-viewOptionsMenu', align: 'end' });
  }
  function closeSearch() { searchSerial++; clearTimeout(timer); search = { kind: 'closed' }; input.value = ''; render(); focusWithoutRing(requiredElement('#session-search-toggle', HTMLButtonElement)); }
  function showSearch() {
    if (frameLayout?.drawer && frameLayout.collapsed) { requiredElement('#toggle-history', HTMLButtonElement).click(); setTimeout(showSearch, 320); return; }
    if (!wide) { requiredElement('#collapse-history', HTMLButtonElement).click(); setTimeout(() => { if (wide) showSearch(); }, 320); return; }
    search = { kind: 'editing', query: '' }; render(); input.focus();
  }
  function performSearch() {
    const query = input.value.trim(); const own = ++searchSerial; clearTimeout(timer);
    if (!query) { search = { kind: 'editing', query }; render(); return; }
    search = { kind: 'loading', query }; render();
    timer = setTimeout(async () => {
      try { const result = await request(wire.searchHits, '/api/sessions/search', { method: 'POST', body: { query, archived_filter: navigation.archived_filter } }); if (own !== searchSerial) return; search = { kind: 'results', query, hits: result.hits }; render(); }
      catch (error) { if (own === searchSerial) { search = { kind: 'failed', query, error: errorMessage(error) }; render(); } }
    }, 250);
  }
  input.addEventListener('input', event => { if (!(event instanceof InputEvent) || !event.isComposing) performSearch(); }); input.addEventListener('compositionend', performSearch);
  input.addEventListener('keydown', event => { if (event.isComposing || event.keyCode === 229) return; if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); if (!event.repeat) closeSearch(); } });
  requiredElement('#session-search-toggle', HTMLButtonElement).append(icon('search-outline', 16)); tip(requiredElement('#session-search-toggle', HTMLButtonElement), '搜索对话', 'Ctrl+K');
  requiredElement('#session-search-toggle', HTMLButtonElement).addEventListener('click', showSearch);
  requiredElement('#session-search-clear', HTMLButtonElement).append(icon('close-fill', 14)); requiredElement('#session-search-clear', HTMLButtonElement).addEventListener('click', closeSearch);
  requiredElement('#session-view-options', HTMLButtonElement).append(icon('sliders-two-outline', 16)); tip(requiredElement('#session-view-options', HTMLButtonElement), '视图选项');
  requiredElement('#session-view-options', HTMLButtonElement).addEventListener('click', () => viewOptions(requiredElement('#session-view-options', HTMLButtonElement)));
  requiredElement('#add-workspace', HTMLButtonElement).append(icon('project-add-outline', 16)); tip(requiredElement('#add-workspace', HTMLButtonElement), '添加工作区', 'Ctrl+O');
  requiredElement('#add-workspace', HTMLButtonElement).addEventListener('click', onAddProject);
  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.repeat || event.isComposing || document.querySelector('dialog[open], [data-menu-popup]')) return;
    if (matchesShortcut(event, 'search', 'Ctrl+K')) { event.preventDefault(); showSearch(); }
    if (matchesShortcut(event, 'project', 'Ctrl+O')) { event.preventDefault(); onAddProject(); }
  });
  document.addEventListener('visibilitychange', render); window.addEventListener('focus', render);
  window.addEventListener('storage', event => { if (event.key?.startsWith('howhow.seen.')) { seen.delete(event.key.slice('howhow.seen.'.length)); render(); } });
  setInterval(render, 30000);
  /** @param {SessionSummary | null | undefined} summary */
  function observe(summary) { if (!summary) return; summaries = [...summaries.filter(item => item.id !== summary.id), summary]; render(); }
  return {
    /** @param {SessionSummary[]} next @param {Navigation} [settings] */
    update(next, settings) { summaries = next; if (settings) navigation = { ...defaults(), ...settings }; render(); onNavigation?.(); }, observe,
    projectTitle,
    projects: () => navigation.projects,
    /** @param {string} project */
    async revealActive(project,expand=false) {
      const filtered=navigation.archived_filter==='only';
      if(filtered)await nav({action:'view',group_by:navigation.group_by,order_by:navigation.order_by,archived_filter:'default'});
      const key=groupKey(project);
      if((filtered||expand)&&navigation.collapsed.includes(key))await nav({action:'collapse',project:key,collapsed:false});
    },
    selected: render,
    /** @param {import('./layout.js').Geometry} value */
    layout(value) { frameLayout = value; wide = value.drawer || !value.collapsed; render(); }, search: showSearch,
    /** @param {string} id @param {HTMLElement} anchor @param {Point} [point] @param {MenuItem[]} [extraItems] */
    sessionMenu(id, anchor, point, extraItems = []) { const item = summaries.find(row => row.id === id); if (!item) return; const entry = rows.get(id) ?? makeRow(item); rows.set(id, entry); rowMenu(entry, anchor, point, extraItems); },
  };
}
