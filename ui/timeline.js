/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Run} Run */
/** @typedef {import('../types/contracts.js').Message} Message */
/** @typedef {import('../types/contracts.js').Block} Block */
/** @typedef {import('../types/contracts.js').ToolBlock} ToolBlock */
/** @typedef {import('../types/contracts.js').Question} Question */
/** @typedef {import('./tool-inspection.js').DisplayTool} DisplayTool */
/** @typedef {(node: Element, top: number) => void} LayoutChange */
/** @typedef {{onWithdraw: (message: Message) => unknown, onRestore: (message: Message) => unknown,
 * hasRestored?: (sessionId: string, messageId: string) => boolean, onLayout: LayoutChange,
 * openTool: (block: DisplayTool) => unknown, openSummary: (message: Message) => unknown,
 * openChanges: (id: string, path?: string) => unknown, openQuestion: (question: Question) => void}} TimelineOptions */
/** @typedef {{root: HTMLElement, lastMessage?: Message, lastBlock?: Block, lastRunning?: boolean, signature?: string,
 * reason?: HTMLElement, updateMessage?: (message: Message) => void, updateSnapshot?: (snapshot: Session) => void,
 * updateBlock?: (block: Block | DisplayTool, running: boolean) => void, updateQuestion?: (question: Question) => void,
 * updateRun?: (run: Run, presentation: {answer: Message | undefined, hasContent: boolean, open: boolean, key: string, messages: Message[]}) => void}} TimelineEntry */
import * as wire from './contracts.js';
import { errorMessage, isRecord, storedValue } from './validation.js';
import { uiStorage } from './ui-state.js';
import { humanError } from './errors.js';
import { element, icon, setText, copyButton } from './dom.js';
import { renderMarkdown } from './markdown.js';
import { createChangeSummary } from './changes.js';
import { turnUsage } from './stats.js';
import { preferences } from './preferences.js';
import { request } from './api.js';
import { createApproval, commandTerminalProps } from './commands.js';
import { tip } from './popups.js';
import { fileButton, openFileFrom } from './file-links.js';
import { formDialog } from './dialogs.js';
import { questionReply, questionStatus } from './question-card.js';
import { renderMessageAttachments } from './attachments.js';

/** @param {{ text: string; }} block */
import { toolDetails, matchLabels } from './tool-inspection.js';
export { renderToolInspection } from './tool-inspection.js';
export { createScrollController } from './scroll-controller.js';
/** @param {Block} block */
function hasText(block) { return 'text' in block && block.text.trim() !== ''; }

/** @param {Node} content */
function shimmer(content) {
  const root = element('span', 'shimmer-label');
  const text = element('span', 'shimmer-text');
  text.append(content);
  root.append(text);
  return root;
}

/** @param {HTMLElement} root @param {boolean} running */
function setShimmer(root, running) {
  root.toggleAttribute('data-shimmer', running);
  root.querySelector(':scope > .shimmer-window')?.remove();
  if (!running || !matchMedia('(prefers-reduced-motion: no-preference)').matches) return;
  const highlight = root.firstElementChild?.cloneNode(true);
  if (!(highlight instanceof HTMLElement)) return;

  const mask = element('span', 'shimmer-mask');
  mask.append(highlight);
  const overlay = element('span', 'shimmer-window');
  overlay.ariaHidden = 'true';
  overlay.inert = true;
  overlay.append(mask);
  root.append(overlay);
}

/** @param {string} title @param {string} glyph @param {string} kind @param {LayoutChange} onLayout @param {string} memoryKey */
function disclosure(title, glyph, kind, onLayout, memoryKey) {
  const root = element('div', `${kind}-root`);
  const disclosure = element('div', 'disclosure-root');
  const header = element('div', 'disclosure-header'); header.dataset.disclosureHeader = '';
  const row = element('div', `disclosure-row ${kind}-row`);
  row.dataset.disclosureRow = ''; row.dataset.expandable = ''; row.role = 'button'; row.tabIndex = 0; row.ariaExpanded = 'false';
  const leading = element('span', `disclosure-leading ${kind}-leading`);
  const idle = element('span', 'disclosure-iconIdle'); idle.append(icon(glyph));
  const hover = icon('chevron-down-outline'); hover.classList.add('disclosure-chevronHover');
  leading.append(idle, hover);
  const titleText = element('span', `disclosure-title ${kind}-title`, title);
  const content = document.createDocumentFragment(); content.append(titleText);
  const separator = element('span', kind === 'reasoning' ? 'reasoning-separator' : 'row-sep'); separator.ariaHidden = 'true'; separator.dataset.shimmerDecoration = '';
  const summary = element('span', kind === 'reasoning' ? 'reasoning-summary' : 'row-summary');
  const summaryText = element('span', kind === 'reasoning' ? 'reasoning-summaryText' : '', '');
  summary.append(summaryText); content.append(separator, summary);
  const animated = shimmer(content); row.append(leading, animated); header.append(row); disclosure.append(header); root.append(disclosure);
  let expanded = false;
  let restoration = 'pending';
  /** @type {HTMLElement | undefined} */
  let body;
  const state = {
    root, row, summaryText, summary, animated, titleText, separator,
    /** @param {string} name */
    setIcon(name) { if (idle.dataset.icon !== name) { idle.replaceChildren(icon(name)); idle.dataset.icon = name; } },
    get expanded() { return expanded; },
    restore() {
      if (restoration === 'pending') {
        restoration = 'done';
        if (uiStorage.getItem(`howhow.disclosure.${memoryKey}`) === 'open') state.toggle();
      }
    },
    onOpen: () => {},
    toggle() {
      const anchor = row.getBoundingClientRect().top;
      expanded = !expanded;
      uiStorage.setItem(`howhow.disclosure.${memoryKey}`, expanded ? 'open' : 'closed');
      row.ariaExpanded = String(expanded);
      disclosure.toggleAttribute('data-open', expanded);
      root.toggleAttribute('data-expanded', expanded);
      if (kind === 'reasoning') {
        summary.hidden = expanded;
        separator.hidden = expanded;
      }
      if (expanded) { leading.replaceChildren(icon('chevron-up-outline')); state.onOpen(); }
      else { leading.replaceChildren(idle, hover); body?.remove(); body = undefined; }
      if (row.isConnected) onLayout(row, anchor);
    },
    /** @param {HTMLElement} next */
    setBody(next) { body?.remove(); body = next; disclosure.append(next); },
  };
  row.addEventListener('click', () => { if (!getSelection()?.toString()) state.toggle(); });
  row.addEventListener('keydown', event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); state.toggle(); } });
  return state;
}

/** @param {string} text @param {boolean} running */
function reasoningPreview(text, running) {
  if (!running) return (text.split('\n', 1)[0] ?? '').replaceAll('**', '');
  let summary = '';
  let paragraphStart = 0;
  const separator = /\r?\n(?:[\t ]*\r?\n)+/g;
  while (true) {
    const next = separator.exec(text);
    const end = next === null ? text.length : next.index + next[0].indexOf('\n');
    const newline = text.indexOf('\n', paragraphStart);
    if (newline !== -1 && newline <= end) {
      const candidate = text.slice(paragraphStart, newline).trim();
      if (candidate) summary = candidate;
    }
    if (next === null) return summary.replaceAll('**', '');
    paragraphStart = next.index + next[0].length;
  }
}

/** @param {LayoutChange} onLayout @param {string} memoryKey */
function createReasoningRow(onLayout, memoryKey) {
  const row = disclosure('思考', 'think-outline', 'reasoning', onLayout, memoryKey);
  let text = '';
  let streaming = false;
  /** @type {HTMLDivElement} */
  let body;
  row.root.dataset.variant = 'think';
  row.onOpen = () => {
    body = element('div', 'reasoning-thinkBody'); renderMarkdown(body, text, true, streaming); row.setBody(body);
  };
  /** @param {Block} block @param {boolean} running */
  function updateBlock(block, running) {
    if (block.kind !== 'reasoning') return;
    text = block.text;
    streaming = running;
    row.root.dataset.state = running ? 'running' : 'ok';
    const summary = reasoningPreview(text, running);
    setText(row.summaryText, summary);
    row.root.toggleAttribute('data-preview', !!summary);
    row.summary.hidden = row.expanded;
    row.separator.hidden = row.expanded;
    row.summary.toggleAttribute('data-streaming', running);
    if (row.expanded) renderMarkdown(body, text, true, running);
    setShimmer(row.animated, running);
    row.restore();
  }
  return { root: row.root, updateBlock };
}
/** @param {LayoutChange} onLayout @param {TimelineOptions['openTool']} openTool @param {string} memoryKey */
function createToolRow(onLayout, openTool, memoryKey) {
  const row = disclosure('工具', 'browse-outline', 'row', onLayout, memoryKey);
  /** @type {DisplayTool | undefined} */ let block;
  /** @type {ReturnType<typeof toolDetails> | undefined} */
  let details;
  /** @type {ReturnType<typeof createApproval> | undefined} */ let approval;
  const suffix = element('span', 'row-summarySuffix'); const totals = element('span', 'row-summarySuffix row-diffStat');
  row.animated.firstElementChild?.append(suffix, totals);
  row.onOpen = () => { if (block) { details = toolDetails(block, openTool); row.setBody(details.root); } };
  /** @param {Block | DisplayTool} next */
  function updateBlock(next) {
    if (next.kind !== 'tool') return;
    const resultChanged = !block?.result && next.result;
    block = next;
    /** @type {Record<string, string>} */
    const names = { glob: '查找路径', read_file: '读取文件', grep: '搜索', read_output: '读取输出', update_plan:'更新计划', ask_user:'询问用户', spawn_task:'创建只读子任务', task_status:'检查子任务', write_file: '创建文件', edit: '编辑文件', delete_file: '删除文件', run: '执行命令' };
    setText(row.titleText, names[block.name] ?? block.name ?? '工具');
    /** @type {Record<string, string>} */
    const glyphs = { glob: 'folder-open-outline', grep: 'search-outline', read_file: 'browse-outline', read_output: 'api-outline', write_file: 'edit-outline', edit: 'edit-outline', delete_file: 'trash-outline', run: 'code-outline' };
    row.setIcon(glyphs[block.name] ?? 'browse-outline');
    const args = storedValue(block.arguments, wire.toolArguments) ?? {};
    const result = wire.toolDetails(block.result) ? block.result : undefined;
    const error = result?.error;
    setText(row.summaryText, block.name === 'run' ? args.command?.split('\n')[0] ?? '' : (typeof error === 'string' ? error : error?.message) ?? (block.name === 'glob' ? `${args.path ?? '.'} · ${args.pattern ?? '*'}` : args.path ?? args.pattern ?? args.output_id ?? ''));
    row.root.dataset.state = block.state; row.root.dataset.tool = block.name;
    row.summary.classList.toggle('row-errorSummary', block.state === 'error');
    const commandLabels = { awaiting_approval: '待批准', launching: '正在启动', running: '运行中' };
    const state = block.command?.state;
    const commandSuffix = block.command && state
      ? state.kind !== 'finished' ? commandLabels[state.kind] : state.outcome.kind === 'exited'
        ? `退出码 ${state.outcome.code ?? '未知'}` : commandTerminalProps(block.command).signal : '';
    setText(suffix, commandSuffix || matchLabels(block.result)); suffix.hidden = !suffix.textContent;
    totals.replaceChildren(); totals.hidden = !result?.change;
    if (result?.change) totals.append(element('span', 'row-diffAdded', `+${result.change.added}`), document.createTextNode(' '), element('span', 'row-diffRemoved', `-${result.change.removed}`));
    const waiting = block.command?.state.kind === 'awaiting_approval';
    setShimmer(row.animated, !waiting && ['preparing', 'running'].includes(block.state));
    if (block.command) {
      if (!approval) { approval = createApproval(block.command); row.root.append(approval.root); }
      approval.update(block.command);
    }
    if (row.expanded) {
      if (details?.updateCommand && block.command) details.updateCommand(block.command, block.permissions);
      else if (resultChanged || block.command) row.onOpen();
    }
    row.restore();
  }
  return { root: row.root, updateBlock };
}

/** @param {Message} message */
function messageActions(message, clock = 'end') {
  const root = element('div', `actions-actions${clock === 'end' ? ' tail-actions' : ''}`);
  root.dataset.clock = clock;
  let label = '';
  if (message.created_ms) {
    const date = new Date(message.created_ms); const now = new Date();
    const time = new Intl.DateTimeFormat('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false }).format(date);
    label = date.toDateString() === now.toDateString() ? time : `${date.getFullYear() === now.getFullYear() ? '' : date.getFullYear() + '/'}${date.getMonth() + 1}/${date.getDate()} ${time}`;
  }
  const timestamp = element('span', clock === 'start' ? 'actions-timeStart' : 'actions-timeEnd', label);
  const copy = copyButton(message.blocks.map(block => block.kind === 'text' ? block.text : '').join(''), 'actions-action');
  if (clock === 'start') root.append(timestamp, copy);
  else {
    const branch = element('button', 'actions-action');
    branch.type = 'button';
    branch.ariaLabel = '在新对话中分支';
    branch.disabled = message.finish_reason !== 'stop';
    branch.append(icon('branch-outline'));
    tip(branch, branch.disabled ? '此回答尚未完整结束' : '在新对话中分支');
    branch.addEventListener('click', () => branch.dispatchEvent(new CustomEvent('howhow-fork', {
      bubbles: true, detail: { message_id: message.id },
    })));
    const info = element('span', 'actions-endInfo');
    info.append(timestamp);
    root.append(copy, branch, info);
  }
  return root;
}

/** @param {Message} message @param {TimelineOptions['openSummary']} openSummary */
function compactionRow(message, openSummary) {
  const root = element('div', 'message-compactionRow');
  const button = element('button', 'message-compactionButton'); button.type = 'button';
  const leading = element('span', 'message-compactionLeading'); leading.ariaHidden = 'true';
  const context = element('span', 'message-compactionContextIcon'); context.append(icon('api-outline'));
  const open = element('span', 'message-compactionOpenIcon'); open.append(icon('chevron-right-outline'));
  leading.append(context, open);
  const separator = element('span', 'message-compactionSep'); separator.ariaHidden = 'true';
  button.append(leading, element('span', 'message-compactionTitle', '上下文已整理'), separator,
    element('span', 'message-compactionSummary', '原始历史保留 · 查看摘要'));
  tip(button, '查看自动整理的摘要；原始聊天历史仍然保留。', '', 'top');
  const problem = element('div', 'detail-metadata'); problem.role = 'alert'; problem.hidden = true;
  button.addEventListener('click', async () => {
    if (button.disabled) return; button.disabled = true; button.ariaBusy = 'true'; problem.hidden = true;
    try { await openSummary?.(message); }
    catch (error) { setText(problem, humanError(errorMessage(error))); problem.hidden = false; }
    finally { button.disabled = false; button.ariaBusy = 'false'; }
  }); root.append(button, problem);
  /** @param {Session} snapshot */
  function updateSnapshot(snapshot) {
    const attempt = snapshot.projection.last_attempt;
    const current = snapshot.projection.summary_message_id === message.id && attempt?.kind === 'committed';
    const unit = snapshot.runs.find(run => run.id === message.run_id)?.budget?.counting === 'koboldcpp_chat_template' ? 'token' : '估算 token';
    const text = current ? `${attempt.covered_messages} 条消息${attempt.input_before && attempt.input_after ? ` · ${attempt.input_before.toLocaleString()} → ${attempt.input_after.toLocaleString()} ${unit}` : ''}` : `摘要 ${Array.from(message.blocks.map(block => 'text' in block ? block.text : '').join('')).length.toLocaleString()} 字符`;
    setText(button.querySelector('.message-compactionSummary'), text);
  }
  return { root, updateSnapshot };
}

/** @param {Question} question @param {TimelineOptions['openQuestion']} openQuestion */
function questionTool(question, openQuestion) {
  const root = element('div', 'chat-flowItem');
  const button = element('button', 'question-tool');
  button.type = 'button';
  const status = element('span', 'question-toolStatus');
  const prompt = element('span', 'question-toolPrompt', question.questions?.map(item => item.question).join(' · ') ?? question.question);
  button.append(icon('question-outline', 16), status, prompt);
  root.append(button);
  button.addEventListener('click', () => openQuestion(question));
  return { root,
    /** @param {Question} next */
    updateQuestion(next) {
    question = next;
    setText(status, questionStatus[next.state.kind]);
  } };
}

/** @param {ToolBlock} block @param {string} runId @param {Question | undefined} pending @returns {Question | undefined} */
function legacyQuestion(block, runId, pending) {
  if (block.state === 'running') return pending;
  const result = wire.toolDetails(block.result) ? block.result : undefined;
  /** @type {Question['state'] | null} */
  const state = result?.answer !== undefined ? { kind: 'answered', answer: result.answer }
    : result?.skipped ? { kind: 'skipped' }
    : result?.answers ? { kind: 'batch_answered', answers: result.answers }
    : block.state === 'stopped' ? { kind: 'cancelled' } : null;
  if (!state) return;
  const args = storedValue(block.arguments, wire.toolArguments);
  if (!args || (args.question === undefined && !args.questions?.length)) return;
  return { id: block.id, run_id: runId, state, options: args.options ?? [],
    ...(args.question === undefined ? {} : { question: args.question }),
    ...(args.questions === undefined ? {} : { questions: args.questions }) };
}

/** @param {HTMLElement} host @param {TimelineOptions} options */
export function createTimeline(host, { onWithdraw, onRestore, hasRestored = () => false, onLayout, openTool, openSummary, openChanges, openQuestion }) {
  /** @type {Map<string, TimelineEntry>} */ const entries = new Map([]);
  const status = element('div', 'chat-running'); status.dataset.chatRunning = '';
  const divider = element('span', 'chat-runningDivider'); divider.ariaHidden = 'true';
  const statusContent = element('span', 'chat-runningContent');
  const statusText = document.createTextNode(''); const animatedStatus = shimmer(statusText); animatedStatus.classList.add('chat-runningText');
  statusContent.append(animatedStatus); status.append(divider, statusContent); status.role = 'status';
  const errorStatus = element('div', 'run-error'); errorStatus.role = 'status';
  /** @type {Session | undefined} */ let latestSnapshot;
  /** @param {Session} snapshot @param {Run} run */
  function turnPresentation(snapshot, run) {
    const messages = snapshot.messages.filter(message => message.run_id === run.id);
    const answer = run.final_message_id ? messages.find(message => message.id === run.final_message_id) : messages.findLast(message => message.role === 'assistant' && message.finish_reason === 'stop' && !message.blocks.some(block => block.kind === 'tool') && message.blocks.some(block => block.kind === 'text' && hasText(block)));
    const interleaved = messages.some(message => message.role === 'user' && message.delivery?.kind === 'included');
    const hasContent = !interleaved && messages.some(message => message.blocks.some(block => (block.kind === 'reasoning' && hasText(block)) || block.kind === 'tool' || (block.kind === 'text' && hasText(block) && message.role === 'assistant' && message.id !== answer?.id)));
    const key = `howhow.turn.${run.id}`;
    const open = run.state.kind !== 'finished' || run.state.outcome !== 'completed' || !hasContent || uiStorage.getItem(key) === 'open'
      || (uiStorage.getItem(key) !== 'closed' && snapshot.runs.at(-1)?.id === run.id);
    return { answer, hasContent, open, key, messages };
  }
  /** @param {Run} run */
  function turnControl(run) {
    const root = element('div', 'chat-flowItem'); root.dataset.chatFlowKind = 'turn-process';
    const button = element('button', 'turn-root'); button.type = 'button'; button.dataset.turnProcess = run.id;
    const label = element('span', 'turn-label'); const chevron = icon('chevron-down-outline'); chevron.classList.add('turn-chevron');
    button.append(label, chevron); root.append(button);
    button.addEventListener('click', () => {
      const top = button.getBoundingClientRect().top;
      const latest = latestSnapshot;
      const selected = latest?.runs.find(item => item.id === run.id);
      if (!latest || !selected) return;
      const current = turnPresentation(latest, selected);
      uiStorage.setItem(current.key, current.open ? 'closed' : 'open'); update(latest); onLayout(button, top);
    });
    return { root,
      /** @param {Run} run @param {ReturnType<typeof turnPresentation>} presentation */
      updateRun(run, presentation) {
      if (run.state.kind !== 'finished') return;
      button.disabled = !presentation.hasContent || run.state.outcome !== 'completed';
      button.toggleAttribute('data-open', presentation.open); button.ariaExpanded = String(presentation.open);
      button.dataset.turnProcessMessages = String(presentation.messages.filter(message => message.role === 'assistant' && message.id !== presentation.answer?.id && message.blocks.some(block => block.kind === 'text' && hasText(block))).length);
      button.dataset.turnProcessToolCalls = String(presentation.messages.flatMap(message => message.blocks).filter(block => block.kind === 'tool').length);
      button.dataset.turnProcessSubagents = '0'; chevron.toggleAttribute('hidden', button.disabled);
      const start = presentation.messages.find(message => message.role === 'user' && !message.delivery)?.created_ms;
      const duration = start && run.finished_ms ? Math.max(1, Math.floor((run.finished_ms - start) / 1000)) : null;
      label.replaceChildren();
      if (run.state.outcome === 'failed') label.textContent = '处理失败';
      else if (['cancelled', 'interrupted'].includes(run.state.outcome)) label.textContent = '已停止';
      else if (duration === null) label.textContent = '已完成';
      else {
        label.append(document.createTextNode('已完成，用时 '));
        if (duration >= 3600) label.append(element('span', 'turn-durationNumber', Math.floor(duration / 3600)), element('span', '', '小时'));
        if (duration >= 60) label.append(element('span', 'turn-durationNumber', Math.floor(duration / 60) % 60), element('span', '', '分'));
        label.append(element('span', 'turn-durationNumber', duration % 60), element('span', '', '秒'));
      }
    } };
  }
  let previousMessageCount = 0;
  /** @param {Message} message @returns {TimelineEntry} */
  function renderUser(message) {
    const row = element('div', 'message-userRow'); const stack = element('div', 'message-userStack');
    const bubble = element('div', 'bubble-bubble', message.blocks.map(block => 'text' in block ? block.text : '').join(''));
    if (!message.delivery) row.dataset.runAnchor = message.run_id;
    const caption = element('div', 'pending-caption');
    const action = element('button'); action.type = 'button';
    action.addEventListener('click', () => {
      if (action.dataset.action === 'withdraw') onWithdraw(message);
      else onRestore(message);
    });
    stack.append(bubble); row.append(stack);
    const attachments=element('div','howhow-message-attachments');stack.append(attachments);
    const actions = messageActions(message, 'start'); actions.hidden = !!message.delivery;
    row.append(caption, actions);
    return { root: row, updateMessage(next) {
      setText(bubble, next.blocks.map(block => 'text' in block ? block.text : '').join('') || '重试');
      if (latestSnapshot) renderMessageAttachments(attachments, latestSnapshot, next.id);
      const state = next.delivery?.kind;
      caption.hidden = !state;
      actions.hidden = !!state && state !== 'included';
      row.dataset.chatFlowKind = state ? 'steering' : 'user';
      caption.replaceChildren();
      if (!state) return;
      const labels = { pending: '待带入下一次请求', included: `已带入第 ${next.delivery?.kind === 'included' ? next.delivery.step : 0} 次请求`, withdrawn: '已撤回', not_sent: '未发送' };
      caption.append(document.createTextNode(labels[state]));
      if (state !== 'included') {
        action.dataset.action = state === 'pending' ? 'withdraw' : 'restore';
        setText(action, state === 'pending' ? '撤回到草稿' : '放回草稿'); caption.append(action);
        if (state === 'pending') {
          const edit = element('button', '', '编辑'); edit.type = 'button';
          edit.addEventListener('click', () => formDialog('编辑待发送消息', form => { const input = element('textarea'); input.value = next.blocks.map(block => 'text' in block ? block.text : '').join(''); input.rows = 5; input.required = true; form.append(input); return input; }, async input => {
            await request(wire.message, `/api/runs/${next.run_id}/steering/${next.id}/edit`, {method:'PUT',body:{id:next.id,text:input.value}});
          }, '保存')); caption.append(edit);
        }
      }
    } };
  }
  /** @param {Session} snapshot */
  function update(snapshot) {
    latestSnapshot = snapshot;
    /** @type {Element[]} */ const desired = [];
    /** @type {Element[]} */
    const pending = [];
    const active = snapshot.runs.at(-1)?.state.kind !== 'finished' ? snapshot.runs.at(-1) : null;
    const runs = new Map(snapshot.runs.map(run => [run.id, run]));
    const questions = snapshot.experience?.questions ?? [];
    const questionsByBlock = new Map(questions.map(question => [question.block_id, question]));
    const repliesByMessage = new Map(questions.flatMap(question => 'message_id' in question.state && question.state.message_id
      ? [[question.state.message_id, question]] : []));
    const presentations = new Map(snapshot.runs.filter(run => run.state.kind === 'finished')
      .map(run => [run.id, turnPresentation(snapshot, run)]));
    /** @param {string} key @param {() => TimelineEntry} factory */
    const get = (key, factory) => {
      const existing = entries.get(key);
      if (existing) return existing;
      const created = factory(); entries.set(key, created); return created;
    };
    for (const message of snapshot.messages) {
      if (message.role === 'user') {
        const question = repliesByMessage.get(message.id);
        const delivery = message.delivery?.kind;
        if (delivery === 'pending' && question) continue;
        // A discarded late reply remains in the transcript store for idempotency.
        if ((delivery === 'withdrawn' || delivery === 'not_sent') && !question) {
          const first = message.blocks[0];
          if (first?.kind === 'text' && storedValue(first.text, isRecord)?.kind === 'answer_to_pending_question') continue;
        }
        if ((delivery === 'pending' || delivery === 'withdrawn') && hasRestored(snapshot.id, message.id)) {
          entries.delete(message.id);
          continue;
        }
        const row = get(message.id, () => {
          if (!question) return renderUser(message);
          const root = questionReply(question, message.created_ms);
          if (!message.delivery) root.dataset.runAnchor = message.run_id;
          return { root };
        });
        if (row.lastMessage !== message) { row.updateMessage?.(message); row.lastMessage = message; }
        (message.delivery?.kind === 'pending' ? pending : desired).push(row.root);
        const run = runs.get(message.run_id);
        if (!message.delivery && run?.state.kind === 'finished') {
          const presentation = presentations.get(run.id);
          if (presentation) { const control = get(`turn-${run.id}`, () => turnControl(run)); control.updateRun?.(run, presentation); desired.push(control.root); }
        }
      } else if (message.role === 'summary') {
        const row = get(message.id, () => compactionRow(message, openSummary)); row.updateSnapshot?.(snapshot); desired.push(row.root);
      } else {
        message.blocks.forEach((block, index) => {
          const presentation = presentations.get(message.run_id);
          const question = block.kind === 'tool' && ['ask_user', 'ask_user_question'].includes(block.name) && (questionsByBlock.get(block.id) ??
            legacyQuestion(block, message.run_id, questions.find(item => !item.block_id && item.run_id === message.run_id && item.state.kind === 'pending')));
          if (question) {
            const row = get('question-tool-' + block.id, () => questionTool(question, openQuestion));
            row.updateQuestion?.(question);
            row.root.hidden = !!presentation && !presentation.open && !['continued', 'reply_queued'].includes(question.state.kind);
            desired.push(row.root);
            if (['answered', 'skipped', 'batch_answered'].includes(question.state.kind) && !('message_id' in question.state && question.state.message_id)) {
              const reply = get('question-reply-' + block.id, () => ({ root: questionReply(question, question.answered_ms) }));
              desired.push(reply.root);
            }
            return;
          }
          const running = active?.id === message.run_id && message.finish_reason === null && index === message.blocks.length - 1;
          const row = get(block.id, () => {
            if (block.kind === 'reasoning') return createReasoningRow(onLayout, block.id);
            if (block.kind === 'tool') return createToolRow(onLayout, openTool, block.id);
            const root = element('div', 'assistant-root'); const body = element('div', 'assistant-body');
            const markdown = element('div'); body.append(markdown); root.append(body);
            return { root, updateBlock(next, running) { if (next.kind === 'text') renderMarkdown(markdown, next.text, false, running); } };
          });
          row.root.classList.add('chat-flowItem');
          if (block.kind === 'text') row.root.dataset.chatGroupPart = 'response';
          const command = block.kind === 'tool' && block.name === 'run' ? snapshot.commands?.find(command => command.call_id === block.call_id && command.run_id === message.run_id) : null;
          if(row.lastBlock!==block||row.lastRunning!==running||command){row.updateBlock?.(command && block.kind === 'tool' ? { ...block, command, permissions: snapshot.permissions } : block, running);row.lastBlock=block;row.lastRunning=running;}
          row.root.hidden = (['reasoning', 'text'].includes(block.kind) && !hasText(block))
            || (!!presentation && !presentation.open && (message.id !== presentation.answer?.id || block.kind !== 'text'));
          desired.push(row.root);
        });
        if (message.finish_reason && message.blocks.some(block => block.kind === 'text' && hasText(block))
            && !message.blocks.some(block => block.kind === 'tool')) {
          const actions = get(`actions-${message.id}`, () => {
            const root = element('div', 'tail-root chat-flowItem'); root.append(messageActions(message)); return { root };
          });
          const presentation = presentations.get(message.run_id);
          actions.root.hidden = !!presentation && !presentation.open && message.id !== presentation.answer?.id;
          if (presentation?.answer?.id === message.id) {
            const run = runs.get(message.run_id);
            if (!run) continue;
            const signature = JSON.stringify([preferences().performanceUsage, snapshot.messages.filter(row => row.run_id === run.id).map(row => row.usage)]);
            if (actions.signature !== signature) { actions.signature = signature; actions.root.querySelector('.usage-root')?.remove(); const usage = turnUsage(snapshot, run); if (usage) actions.root.querySelector('.actions-endInfo')?.prepend(usage); }
          }
          actions.root.dataset.chatFlowKind = 'turn-tail'; desired.push(actions.root);
        }
      }
      const run = runs.get(message.run_id);
      if (run?.state.kind === 'finished' && run.files?.length && snapshot.messages.findLast(row => row.run_id === run.id)?.id === message.id) {
        const card = get(`changes-${run.id}`, () => ({ root: createChangeSummary(run, openChanges) })); desired.push(card.root);
      }
      if (message.id === snapshot.experience?.origin?.inherited_through) {
        const marker = get('fork-boundary-' + message.id, () => {
          const root = element('div', 'howhow-fork-boundary');
          root.append(icon('branch-outline', 16), document.createTextNode('以上为继承的历史消息'));
          return { root };
        });
        desired.push(marker.root);
      }
    }
    const run = snapshot.runs.at(-1);
    const attempt = snapshot.projection.last_attempt;
    const stateLabels = { finished: '', requesting: '正在生成', preparing: '正在准备', executing_tools: '正在执行工具', compacting: '正在整理上下文', stopping: '正在停止' };
    setText(statusText, active ? stateLabels[active.state.kind] ?? '' : ''); setShimmer(animatedStatus, !!active);
    if (active) desired.push(status);
    else if (run?.error) { setText(errorStatus, humanError(run.error)); desired.push(errorStatus); }
    if (!active && attempt?.kind === 'failed' && attempt.run_id===run?.id) {
      const marker = get(`compaction-${attempt.run_id}`, () => {
        const root = element('div', 'message-compactionRow'); const button = element('button', 'message-compactionButton'); button.type = 'button';
        const arrow = icon('chevron-right-outline', 14); const reason = element('div', 'detail-metadata'); reason.hidden = true;
        button.append(arrow, element('span', 'message-compactionTitle', '上下文整理未提交')); button.ariaExpanded = 'false';
        button.addEventListener('click', () => { reason.hidden = !reason.hidden; button.ariaExpanded = String(!reason.hidden); arrow.style.transform = reason.hidden ? '' : 'rotate(90deg)'; });
        root.append(button, reason); return { root, reason };
      });
      setText(marker.reason, humanError(attempt.reason)); desired.push(marker.root);
    }
    desired.push(...pending);
    // Only insert new nodes or truly moved rows. Existing token updates retain focus and selection.
    desired.forEach((node, index) => { if (host.children[index] !== node) host.insertBefore(node, host.children[index] ?? null); });
    const keep = new Set(desired); for (const child of [...host.children]) if (!keep.has(child)) child.remove();
    const ownInput = snapshot.messages.length > previousMessageCount && snapshot.messages.at(-1)?.role === 'user';
    previousMessageCount = snapshot.messages.length;
    return { ownInput };
  }
  return { update, clear() { entries.clear(); host.replaceChildren(); previousMessageCount = 0; } };
}
