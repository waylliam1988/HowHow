/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Connection} Connection */
/** @typedef {import('../types/contracts.js').Capability} Capability */
/** @typedef {import('../types/contracts.js').ToolBlock} ToolBlock */
import * as wire from './contracts.js';
import { errorMessage } from './validation.js';
import { installInputAssist } from './input-assist.js';
import { matchesShortcut } from './preferences.js';
import { request, requestResource, subscribe, subscribeSessions, httpCode } from './api.js';
import { element, icon, setText, displayPath, requiredElement } from './dom.js';
import { mountIcons } from './icons.js';
import { createTimeline, createScrollController, renderToolInspection } from './timeline.js';
import { createComposer } from './composer.js';
import { createQuestionComposer } from './question-card.js';
import { renderMarkdown } from './markdown.js';
import { createGitDocument } from './git-view.js';
import { createChanges } from './changes.js';
import { createLayout } from './layout.js';
import { createRightbar } from './rightbar.js';
import { createHistory } from './history.js';
import { installPopups, tip, keys } from './popups.js';
import { createFileDocument } from './documents.js';
import { createModelMenu } from './model-menu.js';
import { pendingPicker } from './picker.js';
import { applyTheme } from './theme.js';
import { projectRelativePath } from './file-links.js';
import { createNotices } from './notices.js';
import { installTextActions } from './text-actions.js';
import { createTurnNavigation } from './turn-navigation.js';
import { createWidthControls } from './preferences.js';
import { createContextMeter, createPerformanceDock } from './stats.js';
import { createSettings } from './settings.js';
import { createFileBrowser, systemFileActions } from './file-browser.js';
import { createTerminalDocument, terminalClient } from './terminal.js';
import { createSessionViews } from './session-views.js';
import { createSessionPanel } from './session-panel.js';
import { createAttachments } from './attachments.js';
import { createQueuedInput } from './queued-input.js';
import { uiStorage } from './ui-state.js';
import { createConversationHistory } from './conversation-history.js';
import { createConnectionDialog } from './connection-dialog.js';
import { createWorkspaceActions } from './workspace-actions.js';
import { sessionExportActions } from './session-export.js';

/** @type {Session | null} */
let current = null;
/** @type {Connection | null} */
let connection = null;
/** @type {Connection | null} */
let sessionConnection = null;
/** @type {Capability | null} */
let capabilityOverride = null;
/** @type {string | undefined} */
let profileKey;
let profileGeneration=0;
const activeConnection=()=>sessionConnection??connection;
/** @type {(() => void) & { reconnect: () => void; }} */
let unsubscribe;
let connectionGeneration = 0;
const connectionStatus = requiredElement('#connection-status');
const connectionRetry = requiredElement('button', HTMLButtonElement, connectionStatus);
const connectionMessage = requiredElement('[role="status"]', HTMLElement, connectionStatus);
connectionRetry.addEventListener('click', () => {
  if (connectionStatus.dataset.state === 'refresh-required') {
    location.reload();
  } else {
    unsubscribe?.reconnect();
  }
});
/** @type {number | undefined} */
let connectionRecoveryTimer;
/** @type {number | undefined} */
let reconnectStarted;
/** @type {ReturnType<typeof createRightbar>} */
let rightbar;
/** @type {ReturnType<typeof createHistory>} */
let history;
applyTheme();
/** @type {ReturnType<typeof createModelMenu> | undefined} */
let modelUI;
/** @type {ReturnType<typeof createSettings>} */
let settingsUI;
/** @type {ReturnType<typeof createAttachments>} */
let attachments;
/** @type {ReturnType<typeof createQueuedInput>} */
let queuedInput;

const notify = createNotices(requiredElement('#notice'));

const composer = createComposer({ getSession: () => current, notify, getAttachments:()=>attachments?.ids()??[], attachmentsReady:()=>attachments?.ready()??true,onAccepted:(id,ids)=>attachments?.accepted(id,ids),onRestoreAttachments:(id,message)=>attachments?.restore(id,message),deliveryMode:()=>queuedInput?.mode()??'steering',
  loadPromptHistory: () => conversationHistory.loadOlder(false),
  onDraftRestored(sessionId) { if (current?.id === sessionId) timeline.update(current); },
  onRunState(sessionId, run, summary, latest) {
  if (current?.id !== sessionId || current.runs.at(-1)?.id !== run.id) return;
  const old = current.runs.find(record => record.id === run.id);
  if (!old || (old.state.kind === 'finished' && run.state.kind !== 'finished')) return;
  if (latest) { renderSnapshot(latest); return; }
  renderSnapshot({ ...current, runs: current.runs.map(record => record.id === run.id ? run : record),
    summary: summary ?? current.summary });
}, onSubmitted(sessionId) {
  if (current?.id === sessionId) { notify(''); scroll.bottom(); }
  void refreshSessions();
} });
const scroller = requiredElement('#scroller');
const transcript = requiredElement('#timeline');
const scroll = createScrollController(scroller, transcript, requiredElement('#to-bottom', HTMLButtonElement), () => {
  turnNavigation.refresh();
  conversationHistory.saveReadingPosition();
});
const turnNavigation = createTurnNavigation(scroller, transcript, { ...scroll, loadTurn: id => conversationHistory.loadTurn(id) });
const conversationHistory = createConversationHistory({
  scroller, transcript, scroll, getSession: () => current, getGeneration: () => connectionGeneration, renderSnapshot, notify,
});
const contextMeter = createContextMeter(requiredElement('#context-dock'), () => current);
window.addEventListener('howhow-preferences', () => { if (current) timeline.update(current); });
const performanceDock = createPerformanceDock(requiredElement('#performance-dock'));
createWidthControls(requiredElement('#body'));
const changesTemplate = requiredElement('#changes-panel');
for (const node of [changesTemplate, ...changesTemplate.querySelectorAll('[id]')]) { node.setAttribute('data-changes', node.id); node.removeAttribute('id'); }
changesTemplate.remove();
const layout = createLayout({ onChange(geometry) { rightbar?.layout(geometry); history?.layout(geometry); }, onRightUnavailable() { rightbar?.collapse(); } });
const terminalShellKey = 'howhow.terminal-shell';
/**
 * @param {string | undefined} [shell]
 * @param {string} [target]
 * @param {string} [replace]
 */
async function newTerminal(shell, target, replace) {
  const session = current?.id;
  if (!session) return;
  try {
    const chosen = shell ?? localStorage.getItem(terminalShellKey) ?? 'default';
    const create = /** @param {string} id */ (id) => request(wire.terminalInfo, '/api/sessions/' + session + '/terminals', {
      method: 'POST', body: { cwd: '.', shell: id, client: terminalClient },
    });
    const terminal = await create(chosen).catch(/** @param {unknown} error */ (error) => {
      if (!shell && chosen !== 'default' && httpCode(error) === 'ShellNotFound') return create('default');
      throw error;
    });
    if (shell) localStorage.setItem(terminalShellKey, shell);
    if (current?.id === session) rightbar.openTerminal(terminal, target, replace);
    else await request(wire.terminalClosed, '/api/terminals/' + terminal.id + '/close', { method: 'POST' });
  } catch (error) { notify(errorMessage(error)); }
}
rightbar = createRightbar({ notify, openProjectFile: () => openProjectFile(), onPresentation: /** @param {import('./layout.js').Presentation} value */ (value) => layout.setRightbar(value),
  newTerminal,
  renderContent(tab, initial, navigatorFor) {
    let data = initial;
    /** @param {string} path @param {string} kind */
    const reference = (path, kind) => composer.insert(`@${kind === 'directory' ? 'folder' : 'file'}(${JSON.stringify(path)}) `);
    if (tab.kind === 'files') return createFileBrowser(initial, { openFile: path => rightbar.openFile(path), reference }, tab.reference || '.');
    if (tab.kind === 'terminal') return createTerminalDocument(tab, {
      onTitle: (title, agent) => rightbar.terminalTitle(initial.id, tab.id, agent ? 'Agent · ' + title : title),
      onAgentExit: () => rightbar.agentTerminalExit(initial.id, tab.id),
      newTerminal: () => newTerminal(undefined, undefined, tab.id),
    });
    if (tab.kind === 'info') return sessionViews.info(initial);
    if (tab.kind === 'file') return createFileDocument(tab, initial, () => rightbar.contentReady(tab.id, initial.id), {
      openFile: path => rightbar.replaceFile(tab.id, path), reference, navigatorFor,
    });
    if (tab.kind === 'git') return createGitDocument(initial, {
      openFile: path => rightbar.openFile(path),
      quote: text => { if (current?.id === initial.id) composer.quote(text); },
      ready: () => rightbar.contentReady(tab.id, initial.id),
    });
    if (tab.kind === 'changes') {
      const panel = changesTemplate.cloneNode(true);
      if (!(panel instanceof HTMLElement)) throw new Error('文件改动面板不可用。');
      panel.hidden = false;
      const root = element('div'); root.append(panel);
      const controller = createChanges({ panel, getSession: () => data, notify, fixedRunId: tab.reference,
        isVisible: () => rightbar.isVisible(tab.id, initial.id), onSelectRun: id => rightbar.openChanges(id),
        onContentReady: () => rightbar.contentReady(tab.id, initial.id) });
      return { root, update(next) { data = next; controller.update(next); }, visible: shown => controller.visible(shown, tab.reference),
        dispose: controller.dispose, refresh: () => requiredElement('[data-changes="refresh-changes"]', HTMLButtonElement, panel).click() };
    }
    const root = element('div', 'summary-body');
    /** @type {string | undefined} */ let signature;
    /** @type {ReturnType<typeof renderToolInspection> | undefined} */ let inspection;
    /** @type {ToolBlock | undefined} */ let inspectedBlock;
    /** @param {Session} next */
    function update(next) {
      data = next;
      if (tab.kind === 'summary') {
        const message = next.messages.find(message => message.id === tab.reference);
        const text = message?.blocks.map(block => 'text' in block ? block.text : '').join('') ?? '此摘要不在当前聊天中。';
        if (text !== signature) { signature = text; renderMarkdown(root, text); }
      } else {
        const block = next.messages.flatMap(message => message.blocks).find(block => block.id === tab.reference);
        if (block?.kind !== 'tool') { setText(root, '此文档不在当前聊天中。'); return; }
        const command = next.commands?.find(command => command.call_id === block.call_id);
        if(!command&&inspectedBlock===block)return;inspectedBlock=block;
        const value = command ? { ...block, command } : block;
        if (!inspection) { inspection = renderToolInspection(value, args => request(wire.outputPage, `/api/sessions/${initial.id}/outputs`, { method: 'POST', body: args })); root.replaceChildren(inspection); }
        else inspection.update(value);
      }
    }
    return { root, update, refresh: () => update(data) };
  },
});
history = createHistory({ getSessionId: () => current?.id,
  onOpen: id => { void openSession(id).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error))); },
  onAddProject() { void addWorkspace(); },
  onNavigation:()=>updateProjectLabels(),
  onNewChat: project => { void newChat(project); },
  onArchived(id) {
    if (current?.id === id) clearSession();
  },
  notify,
  canRead: () => !layout.geometry()?.drawerOpen && !layout.geometry()?.fullscreen && !document.querySelector('dialog[open]'),
});
const questionComposer = createQuestionComposer({ onRestoreFocus: composer.focus });
const timeline = createTimeline(requiredElement('#timeline'), {
  onWithdraw: message => composer.withdraw(message), onRestore: message => composer.restore(message),
  hasRestored: composer.hasRestored,
  onLayout: (node, top) => scroll.compensate(node, top),
  openTool(block) {
    rightbar.openTool(block.id);
  },
  openSummary(message) {
    rightbar.openSummary(message.id);
  },
  openChanges: id => rightbar.openChanges(id),
  openQuestion: questionComposer.open,
});
const sessionViews = createSessionViews({
  onSession: renderSnapshot, openSession, notify, openTool: id => rightbar.openTool(id),
  openGit: () => { sessionPanel.dismissOverlay(); rightbar.openGit(); },
  draftChangeRequest: () => {
    sessionPanel.dismissOverlay();
    composer.insert('请根据当前分支和本地变更，起草变更请求的标题和说明。');
  },
});
const sessionPanel = createSessionPanel(sessionViews);
attachments=createAttachments({getSession:()=>current,notify,changed:()=>composer.update()});
queuedInput=createQueuedInput({getSession:()=>current,onSession:renderSnapshot,notify,onModeChange:()=>composer.update()});
const inputAssist = installInputAssist({getSession:()=>current,composer,notify,pickFiles:()=>attachments.pickFiles(),commands:{
 new:{label:'新对话',run:()=>newChat()},files:{label:'项目文件',run:()=>rightbar.searchFiles()},terminal:{label:'新建终端',run:()=>document.dispatchEvent(new Event('howhow-new-terminal'))},
 settings:{label:'设置',run:()=>settingsUI.show()},plan:{label:'计划与会话信息',run:()=>sessionPanel.toggle()},stop:{label:'停止当前运行',run:()=>composer.stop()},
 fork:{label:'从当前对话分支',run:async()=>{if (!current) return; const child=await request(wire.session, `/api/sessions/${current.id}/fork`,{method:'POST',body:{}});await openSession(child.id);}},model:{label:'模型连接',run:()=>settingsUI.show('models')}
}});


new ResizeObserver(entries => {
  const width = entries[0]?.contentRect.width;
  if (width === undefined) return;
  requiredElement('#body').style.setProperty('--howhow-conversation-column-width', `${width}px`);
}).observe(requiredElement('#body'));
const composerObserver = new ResizeObserver(() => {
  const scroller = requiredElement('#scroller');
  scroller.style.setProperty('--howhow-composer-height', `${requiredElement('#composer-seat').offsetHeight}px`);
  scroller.style.setProperty('--howhow-conversation-viewport-height', `${scroller.clientHeight}px`);
  requiredElement('#body').style.setProperty('--howhow-conversation-viewport-width', `${scroller.clientWidth}px`);
  scroll.changed();
});
composerObserver.observe(requiredElement('#composer-seat'));
composerObserver.observe(requiredElement('#scroller'), { box: 'border-box' });
requiredElement('#history').addEventListener('pointerenter', () => requiredElement('#history').classList.remove('sidebar-quietBars'));
requiredElement('#history').addEventListener('pointerleave', () => requiredElement('#history').classList.add('sidebar-quietBars'));

function clearSession() {
  conversationHistory.clear();
  ++connectionGeneration;
  ++profileGeneration;
  unsubscribe?.();
  updateConnectionStatus();
  current = null;
  profileKey = undefined;
  sessionConnection = null;
  capabilityOverride = null;
  localStorage.setItem('howhow.last-session', '');
  document.querySelector('[data-session-lineage]')?.remove();
  setConversationPhase(false);
  setText(requiredElement('#hero-project-label'), '选择工作区');
  tip(requiredElement('#hero-project', HTMLButtonElement), '选择工作区');
  composer.close();
  questionComposer.update(null);
  inputAssist.close();
  attachments.close();
  timeline.clear();
  turnNavigation.update(null);
  queuedInput.update(null);
  sessionViews.update(null);
  sessionPanel.update(null);
  contextMeter.update(null);
  performanceDock.update(null);
  rightbar.openSession(null);
  modelUI?.close(false);
  modelUI?.update();
  history.selected();
  scroll.reset();
}

/** @param {boolean} hasMessages */
function setConversationPhase(hasMessages) {
  requiredElement('#conversation').dataset.phase = hasMessages ? 'active' : 'hero';
  requiredElement('.conversation-header').classList.toggle('conversation-headerBlank', !hasMessages);
  requiredElement('#composer-stack').classList.toggle('conversation-composerHero', !hasMessages);
  requiredElement('#composer').classList.toggle('input-hero', !hasMessages);
  requiredElement('#hero-workspace').hidden = hasMessages;
  requiredElement('#header-cluster').hidden = !hasMessages;
  requiredElement('.conversation-headerUtilities').hidden = !hasMessages;
}

/** @param {Session} snapshot */
function renderSnapshot(snapshot) {
  const previous = current;
  if (!previous || snapshot.id !== previous.id) return;
  if (snapshot.navigation?.visibility === 'archived') { clearSession(); return; }
  // A delayed initial SSE snapshot cannot undo an acknowledged terminal state.
  if (snapshot.runs.some(run => run.state.kind !== 'finished'
      && previous.runs.some(old => old.id === run.id && old.state.kind === 'finished'))) return;
  if (previous.history_offset !== undefined) {
    const offset = snapshot.history_offset ?? 0;
    const visibleOffset = previous.history_offset;
    let messages = snapshot.messages;
    if (offset < visibleOffset && snapshot.history_offset === undefined) {
      messages = messages.slice(visibleOffset);
      snapshot = { ...snapshot, history_offset: visibleOffset, messages };
    } else if (offset > visibleOffset) {
      snapshot = { ...snapshot, history_offset: visibleOffset,
        messages: [...previous.messages.slice(0, offset - visibleOffset), ...messages] };
    }
    if (previous.turn_outline && !snapshot.turn_outline) snapshot = { ...snapshot, turn_outline: previous.turn_outline };
  }
  current = snapshot;
  conversationHistory.update(snapshot);
  setConversationPhase(snapshot.messages.length > 0);
  const project = displayPath(snapshot.project);
  setText(requiredElement('#project', HTMLButtonElement), history.projectTitle(snapshot.project));
  tip(requiredElement('#project', HTMLButtonElement), project);
  setText(requiredElement('#hero-project-label'), history.projectTitle(snapshot.project));
  tip(requiredElement('#hero-project', HTMLButtonElement), project);
  setText(requiredElement('#title'), snapshot.title);
  const { ownInput } = timeline.update(snapshot);
  turnNavigation.update(snapshot); contextMeter.update(snapshot); performanceDock.update(snapshot);
  sessionViews.update(snapshot);
  sessionPanel.update(snapshot);
  attachments.update(snapshot);queuedInput.update(snapshot);
  const origin=snapshot.experience?.origin??snapshot.experience?.parent_task;
  const crumbs = requiredElement('.conversation-crumbs');
  const existing = crumbs.querySelector('[data-session-lineage]');
  let lineage = existing instanceof HTMLButtonElement ? existing : null;
  if(origin){if(!lineage){lineage=element('button','conversation-crumb');lineage.type='button';lineage.dataset.sessionLineage='';requiredElement('.conversation-crumbs').prepend(lineage);}lineage.textContent=`${origin.title} /`;lineage.onclick=()=>{void openSession(origin.session_id).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)));};}else lineage?.remove();
  const profile=JSON.stringify([snapshot.id,snapshot.experience?.profile_id]);
  if(profile!==profileKey){profileKey=profile;sessionConnection=null;capabilityOverride=null;const generation=++profileGeneration;void request(wire.profileResult, `/api/sessions/${snapshot.id}/profile`).then(value=>{if(generation===profileGeneration){sessionConnection=value.connection;capabilityOverride=value.capability_override;modelUI?.connectionChanged(value.connection,value.model_name);}}).catch(/** @param {unknown} error */ (error)=>{if(snapshot.experience?.profile_id)notify(errorMessage(error));});}
  composer.update();questionComposer.update(snapshot);modelUI?.update();
  rightbar.update(snapshot);
  for (const command of snapshot.commands ?? []) {
    if (!['launching', 'running'].includes(command.state.kind)) continue;
    if (command.binding.mode === 'interactive' && !command.terminal_id) continue;
    const key = 'howhow.command-tab.' + command.id;
    if (uiStorage.getItem(key)) continue;
    const block = snapshot.messages.filter(message => message.run_id === command.run_id)
      .flatMap(message => message.blocks).find(item => item.kind === 'tool' && item.call_id === command.call_id);
    if (block) {
      uiStorage.setItem(key, 'opened');
      if (command.terminal_id) rightbar.openTerminal({ id: command.terminal_id, title: 'Agent · PowerShell' });
      else rightbar.openTool(block.id);
    }
  }
  history.observe(snapshot.summary);
  const run = snapshot.runs.at(-1);
  const budget = run?.budget;
  scroll.changed(ownInput);
}

async function refreshSessions() {
  const result = await request(wire.sessionList, '/api/sessions');
  history.update(result.sessions, result.navigation);
  return result.sessions;
}

/** @param {string | undefined} [state] */
function updateConnectionStatus(state) {
  clearTimeout(connectionRecoveryTimer);
  if (!state) {
    connectionStatus.hidden = true;
    reconnectStarted = undefined;
    return;
  }
  if (state === 'connected' && connectionStatus.hidden) return;
  const remaining = reconnectStarted === undefined ? 0 : 800 - (performance.now() - reconnectStarted);
  if (state === 'connected' && remaining > 0) {
    connectionRecoveryTimer = setTimeout(() => updateConnectionStatus(state), remaining);
    return;
  }
  reconnectStarted = state === 'connecting' ? performance.now() : undefined;
  connectionStatus.dataset.state = state;
  connectionStatus.hidden = false;
  const recovered = state === 'connected';
  connectionRetry.hidden = recovered;
  connectionMessage.hidden = !recovered;
  const label = recovered ? '连接成功' : state === 'connecting' ? '重新连接中'
    : state === 'refresh-required' ? '凭据已失效，刷新页面' : '连接异常，刷新重试';
  const graphic = icon(recovered ? 'check-circle-outline' : 'refresh-outline', 14);
  const target = recovered ? connectionMessage : connectionRetry;
  target.replaceChildren(graphic, element('span', '', label));
  if (!recovered) connectionRetry.ariaLabel = label;
  if (recovered) connectionRecoveryTimer = setTimeout(() => { connectionStatus.hidden = true; }, 2000);
}

/** @param {string} id */
async function openSession(id) {
  conversationHistory.leave();
  const generation = ++connectionGeneration;
  unsubscribe?.();
  const snapshot = await request(wire.session, `/api/sessions/${id}?turns=12`);
  if (generation !== connectionGeneration) return;
  if (snapshot.navigation?.visibility === 'archived') throw new Error('此对话已归档，请先取消归档。');
  updateConnectionStatus();
  timeline.clear(); current = snapshot;
  conversationHistory.prepareSession();
  // Preserve the outgoing pane's scroll before clearing its asynchronous Diff body.
  rightbar.openSession(snapshot);
  composer.open(snapshot); renderSnapshot(snapshot); scroll.reset();
  localStorage.setItem('howhow.last-session', id);
  layout.closeDrawer(); history.selected();
  notify('');
  unsubscribe = subscribe(id, snapshot => {
    if (generation === connectionGeneration) renderSnapshot(snapshot);
  }, state => {
    if (generation === connectionGeneration) updateConnectionStatus(state);
  }, snapshot.history_offset);
  if (!await conversationHistory.restoreBookmark(snapshot, generation)) return;
  await refreshSessions();
  if (generation === connectionGeneration) await history.revealActive(snapshot.project);
}

const { newChat, addWorkspace, openProjectFile, chooseProject } = createWorkspaceActions({
  getSession: () => current, getHistory: () => history, openSession, focusComposer: composer.focus,
  openFile: path => rightbar.openFile(path), notify,
});
const openConnection = createConnectionDialog({
  getConnection: () => connection,
  onConnected(result) {
    connection = result.connection;
    if (!current?.experience?.profile_id) {
      sessionConnection = null;
      profileKey = undefined;
      if (current) renderSnapshot(current);
    }
    modelUI?.connectionChanged(activeConnection(), result.model_name);
  },
  focusComposer: composer.focus,
});
function updateProjectLabels(){if(!current||!history)return;for(const selector of ['#project','#hero-project-label'])setText(document.querySelector(selector),history.projectTitle(current.project));}
modelUI=createModelMenu({getSession:()=>current,getConnection:activeConnection,getCapabilityOverride:()=>capabilityOverride,onSession:renderSnapshot,openConnection,notify});
settingsUI = createSettings({ getSession: () => current, getConnection: activeConnection, openConnection, onSession: renderSnapshot, notify, deliveryMode: queuedInput });
requiredElement('#settings', HTMLButtonElement).addEventListener('click',()=>{void settingsUI.show().catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)));});
document.addEventListener('howhow-load-image',async event=>{const session=current;if(!session)return;try{const path=projectRelativePath(event.detail.path,session.project);const response=await requestResource(`/api/sessions/${session.id}/resource`,{method:'POST',body:{path}});const blob=await response.blob();if(!blob.type.startsWith('image/'))throw new Error('引用内容不是图片');event.detail.resolve(blob);}catch(error){event.detail.reject(error);}});
document.addEventListener('howhow-open-file', event => {
  if (!current) return;
  try { rightbar.openFile(projectRelativePath(event.detail.path, current.project), event.detail.line); }
  catch (error) { notify(errorMessage(error)); }
});
window.addEventListener('howhow-profiles-changed',()=>{profileKey=undefined;if(current)renderSnapshot(current);});
document.addEventListener('howhow-open-session',event=>{void openSession(event.detail.id).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)));});
document.addEventListener('howhow-new-terminal', () => void newTerminal());
document.addEventListener('howhow-fork',async event=>{const source=current?.id;if(!source)return;try{const child=await request(wire.session, `/api/sessions/${source}/fork`,{method:'POST',body:{message_id:event.detail.message_id}});await refreshSessions();await openSession(child.id);}catch(error){notify(errorMessage(error));}});
installTextActions({ quote: text => composer.quote(text), notify });
document.querySelectorAll('[data-close]').forEach(button => button.addEventListener('click', () => button.closest('dialog')?.close()));
try {
  mountIcons();
  installPopups();
  composer.update();
  const sessionMenu = element('button', 'sidebar-iconButton conversation-headerMenuButton'); sessionMenu.type = 'button'; sessionMenu.ariaLabel = '会话更多操作'; sessionMenu.append(icon('ellipsis-outline', 16)); tip(sessionMenu, '更多操作');
  requiredElement('.conversation-headerUtilities').append(sessionMenu);
  requiredElement('#project', HTMLButtonElement).hidden=true;
  const openSessionMenu = /** @param {import('./popups.js').Point} [point] */ (point) => {
    const session = current;
    if (!session) return;
    history.sessionMenu(session.id, sessionMenu, point, [
      ...systemFileActions(session.id, '.', notify, true),
      { label: '编辑计划', run: () => sessionViews.editPlan(session) },
      { label: '新建只读子任务', disabled: !!session.experience?.parent_task, run: () => sessionViews.newTask(session) },
      ...sessionExportActions(session, notify),
    ]);
  };
  sessionMenu.addEventListener('click', () => openSessionMenu());
  requiredElement('#title').addEventListener('contextmenu', event => {
    if (!current) return;
    event.preventDefault();
    openSessionMenu({ x: event.clientX, y: event.clientY });
  });
  requiredElement('#settings', HTMLButtonElement).prepend(icon('settings-outline',16));tip(requiredElement('#settings', HTMLButtonElement),'设置');
  const down = icon('chevron-down-outline', 16); requiredElement('#to-bottom', HTMLButtonElement).append(down);
  requiredElement('#toggle-history', HTMLButtonElement).append(icon('panel-left-outline', 16));
  requiredElement('#collapse-history', HTMLButtonElement).append(icon('panel-left-outline', 16));
  requiredElement('#header-new-chat', HTMLButtonElement).append(icon('new-chat-outline', 16));
  const expandRight = icon('panel-left-outline', 16); expandRight.classList.add('right-expand-icon'); requiredElement('#rightbar-open', HTMLButtonElement).append(expandRight);
  requiredElement('.sidebar-newSessionContent').prepend(icon('new-chat-medium', 14));
  const folder = icon('folder-open', 16); folder.classList.add('hero-folder');
  const workspaceChevron = icon('chevron-down-outline', 12); workspaceChevron.classList.add('hero-chevron');
  requiredElement('#hero-project', HTMLButtonElement).prepend(folder); requiredElement('#hero-project', HTMLButtonElement).append(workspaceChevron);
  const modelChevron = icon('chevron-down-outline', 12); modelChevron.classList.add('model-chevron');
  requiredElement('#connection', HTMLButtonElement).append(modelChevron);
  layout.start();
  tip(requiredElement('#new-chat', HTMLButtonElement), '新对话', 'Ctrl+N', 'right');
  tip(requiredElement('#header-new-chat', HTMLButtonElement), '新对话', 'Ctrl+N');
  const newKeys = keys('Ctrl+N'); newKeys.classList.add('sidebar-newSessionShortcut'); requiredElement('#new-chat', HTMLButtonElement).append(newKeys);
  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing || event.repeat || document.querySelector('dialog[open], [data-menu-popup]')) return;
    if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key === '/') {
      event.preventDefault();
      void settingsUI.show('shortcuts').catch(/** @param {unknown} error */ (error) => notify(errorMessage(error)));
    }
    if (event.altKey && !event.ctrlKey && !event.metaKey && event.key.toLowerCase() === 'p') {
      event.preventDefault();
      rightbar.searchFiles();
    }
    if (matchesShortcut(event, 'newChat', 'Ctrl+N')) { event.preventDefault(); void newChat(); }
  });
  const bootstrap = await request(wire.bootstrap, '/api/bootstrap'); connection = bootstrap.connection;
  modelUI.connectionChanged(connection,bootstrap.model_name);
  const sessions = await refreshSessions();
  const last = localStorage.getItem('howhow.last-session');
  const active = sessions.filter(session => session.navigation?.visibility !== 'archived');
  const selected = last === '' ? undefined : active.find(session => session.id === last) ?? active[0];
  if (selected) await openSession(selected.id);
  else if (!sessions.length && !pendingPicker()) chooseProject();
  else clearSession();
  const pending=pendingPicker();if(pending?.kind==='directory')void addWorkspace();else if(pending?.kind==='file')void openProjectFile();
  subscribeSessions(result => history.update(result.sessions, result.navigation), state => { requiredElement('#sessions').dataset.connection = state; });
} catch (error) {
  const startupError = requiredElement('#startup-error');
  requiredElement('[role="alert"]', HTMLElement, startupError).textContent = `启动失败：${errorMessage(error)}`;
  requiredElement('button', HTMLButtonElement, startupError).addEventListener('click', () => location.reload());
  startupError.hidden = false;
}
