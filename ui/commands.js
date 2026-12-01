/** @typedef {import('../types/contracts.js').Command} Command */
/** @typedef {import('../types/contracts.js').Decision} Decision */
/** @typedef {{command: string, cwd?: string, output?: string, copyText?: string, running?: boolean,
 * background?: boolean, exitCode?: number | null | undefined, signal?: string | undefined}} TerminalProps */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { tip } from './popups.js';
import { request } from './api.js';
import { element, setText } from './dom.js';
import { parseAnsiLines } from './ansi.js';

/** @param {string | undefined} state */
export function stateDot(state, extra = '') {
  const classes = extra ? ` ${extra}` : '';
  if (state !== 'ongoing') {
    const dot = element('span', `command-state-dot${classes}`);
    dot.dataset.state = state;
    dot.ariaHidden = 'true';
    return dot;
  }

  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('class', `command-state-ring${classes}`);
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', '14');
  svg.setAttribute('height', '14');
  svg.setAttribute('aria-hidden', 'true');
  svg.dataset.state = 'ongoing';

  const rotor = document.createElementNS(ns, 'g');
  for (const opacity of ['.25', '1']) {
    const segment = document.createElementNS(ns, 'circle');
    segment.setAttribute('cx', '12');
    segment.setAttribute('cy', '12');
    segment.setAttribute('r', '9.5');
    segment.setAttribute('opacity', opacity);
    rotor.append(segment);
  }
  svg.append(rotor);

  function synchronize() {
    for (const animation of svg.getAnimations({ subtree: true })) animation.startTime = 0;
  }
  svg.addEventListener('animationstart', synchronize);
  return svg;
}

/** @param {TerminalProps} initial @param {{maxLines?:number, storageKey?:string}} [options] */
export function createTerminal(initial, { maxLines = 16, storageKey } = {}) {
  const root = element('div', 'terminal-block row-terminalBody'); root.dataset.terminal = '';
  const header = element('div', 'terminal-header'); header.dataset.terminalBanner = '';
  const prompt = element('div', 'terminal-prompt');
  const badge = element('span', 'terminal-status');
  const copy = element('button', 'terminal-copyButton', '复制'); copy.type = 'button';
  const output = element('div', 'terminal-output'); output.dataset.terminalOutput = '';
  const empty = element('div', 'terminal-empty', '无输出');
  const commandScroll = new ResizeObserver(entries => {
    for (const { target } of entries) {
      const line = target.getAttribute('data-command-text');
      if (target.scrollWidth > target.clientWidth) {
        target.setAttribute('tabindex', '0');
        target.setAttribute('role', 'group');
        target.ariaLabel = `命令第 ${line} 行`;
      } else {
        for (const attribute of ['tabindex', 'role', 'aria-label']) target.removeAttribute(attribute);
      }
    }
  });
  let props = initial;
  /** @type {string | undefined} */ let previousCommand;
  /** @type {string} */
  let previousDot;
  let expanded = storageKey && localStorage.getItem(storageKey) === 'expanded';
  let copied = false;
  header.append(prompt, badge, copy); root.append(header);
  copy.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(props.copyText ?? props.output ?? ''); copied = true; setText(copy, '已复制');
      setTimeout(() => { copied = false; setText(copy, '复制'); }, 1000);
    } catch (error) { tip(copy, `复制失败：${errorMessage(error)}`); }
  });
  function renderOutput() {
    const parsed = parseAnsiLines(props.output ?? '');
    if (parsed.length > 1 && parsed.at(-1)?.every(span => span.text === '')) parsed.pop();
    const isEmpty = parsed.every(line => line.every(span => !span.text.trim()));
    const body = !props.background && (!props.running || !isEmpty);
    root.toggleAttribute('data-body', body);
    if (!body) { output.remove(); empty.remove(); return isEmpty; }
    if (isEmpty) { output.remove(); if (!empty.isConnected) root.append(empty); return true; }
    empty.remove();
    const hidden = parsed.length - maxLines; const capped = hidden > 0 && !expanded;
    const head = Math.ceil(maxLines / 2); const tail = maxLines - head;
    const rows = capped ? [...parsed.slice(0, head), null, ...parsed.slice(parsed.length - tail)] : [...parsed];
    if (!capped && hidden > 0) rows.push(null);
    // Keep unchanged line nodes while a command streams so selection and horizontal scroll survive.
    const old = [...output.children];
    /** @type {Element[]} */ const next = [];
    rows.forEach((line, index) => {
      const signature = JSON.stringify(line);
      let node = old[index];
      if (!(node instanceof HTMLElement) || node.dataset.signature !== signature) {
        if (line === null) {
          const toggle = element('button', 'terminal-expand', expanded ? '收起' : `展开 ${hidden} 行`); toggle.type = 'button'; toggle.ariaExpanded = String(expanded);
          node = toggle;
          toggle.addEventListener('click', () => { expanded = !expanded; if (storageKey) localStorage.setItem(storageKey, expanded ? 'expanded' : 'collapsed'); renderOutput(); });
        } else {
          node = element('div', 'terminal-line');
          for (const span of line) {
            if (!span.style) node.append(document.createTextNode(span.text));
            else { const token = element('span', '', span.text); Object.assign(token.style, span.style); node.append(token); }
          }
        }
        if (node instanceof HTMLElement) node.dataset.signature = signature;
      } else if (line === null) setText(node, expanded ? '收起' : `展开 ${hidden} 行`);
      next.push(node);
    });
    next.forEach((node, index) => { if (output.children[index] !== node) output.insertBefore(node, output.children[index] ?? null); });
    const keep = new Set(next); for (const node of [...output.children]) if (!keep.has(node)) node.remove();
    if (!output.isConnected) root.append(output); return false;
  }
  /** @param {TerminalProps} next */
  function update(next) {
    props = next;
    root.toggleAttribute('data-running', !!props.running);
    const status = props.background ? undefined : props.signal ?? (props.exitCode === null ? '无退出码' : props.exitCode ? `退出码 ${props.exitCode}` : undefined);
    const dot = props.running ? 'ongoing' : status ? 'error' : 'done';
    if (previousCommand !== props.command || previousDot !== `${dot}:${props.background}`) {
      previousCommand = props.command;
      previousDot = `${dot}:${props.background}`;
      commandScroll.disconnect();
      prompt.replaceChildren();
      if (!props.background) { const label = element('span', 'terminal-runStateLabel', props.running ? '运行中' : status ? '失败' : '已完成'); label.dataset.terminalStateLabel = ''; prompt.append(label); }
      const lines = props.command.replace(/\n$/, '').split('\n');
      lines.forEach((line, index) => {
        const row = element('div', 'terminal-promptLine');
        if (index === 0 && !props.background) row.append(stateDot(dot, 'terminal-runState'));
        const cwd = element('span', 'terminal-cwd', index > 0 || !props.cwd ? '$' : props.cwd.replace(/[/\\]+$/, '').split(/[/\\]/).at(-1) || props.cwd);
        cwd.dataset.terminalPrompt = '';
        const text = element('span', 'terminal-command', line);
        text.dataset.commandText = String(index + 1);
        row.append(cwd, text);
        prompt.append(row);
        commandScroll.observe(text);
      });
    }
    badge.hidden = status === undefined; setText(badge, status ?? '');
    const isEmpty = renderOutput();
    copy.hidden = props.copyText === undefined && (!!props.background || !!props.running || isEmpty);
    if (!copied) setText(copy, '复制');
  }
  update(initial); return { root, update };
}

/** @param {Command} initial */
export function createApproval(initial) {
  const root = element('div', 'approval-root'); root.dataset.approvalKey = initial.id;
  const card = element('div', 'approval-card'); const strip = element('div', 'approval-strip');
  strip.append(stateDot('warning'), document.createTextNode('等待批准'));
  const body = element('div', 'approval-body'); body.dataset.approvalScroll = ''; body.tabIndex = 0; body.role = 'group'; body.ariaLabel = '命令详情';
  const heading = element('div', 'approval-heading'); heading.append(element('div', 'approval-headline', '允许执行这条命令？'));
  const description = element('p', 'approval-description', `PowerShell ${initial.binding.shell.version} · ${initial.binding.cwd.replace(/^\\\\\?\\/, '')}`);
  const detail = element('div', 'approval-command'); const pre = element('pre', 'approval-script', initial.binding.command); detail.append(pre);
  if (initial.binding.mode === 'interactive') description.prepend('交互终端 · ');
  const problem = element('div', 'detail-metadata'); problem.role = 'status'; problem.hidden = true;
  body.append(heading, description, detail, problem);
  const actions = element('div', 'approval-actionRow');
  /** @type {Map<Decision, HTMLButtonElement>} */
  const buttons = new Map([]);
  for (const [decision, label, variant] of /** @type {const} */ ([['deny', '拒绝', 'outline approval-reject'], ['allow_once', '本次允许', 'outline'], ['allow_session_exact_command', '本会话允许这条精确命令', 'primary']])) {
    const button = element('button', `button-button button-md button-${variant}`, label); button.type = 'button';
    button.addEventListener('click', () => { void answer(decision); }); buttons.set(decision, button); actions.append(button);
  }
  const query = element('button', 'quiet', '重新查询审批结果'); query.type = 'button'; query.hidden = true;
  problem.append(query); card.append(strip, body, actions); root.append(card);
  let command = initial;
  let phase = 'idle';
  let composing = false;
  let waitForKeyRelease = false;
  function controls() { root.ariaBusy = String(phase !== 'idle'); for (const button of buttons.values()) button.disabled = phase !== 'idle'; }
  /** @param {string} message */
  function report(message) { problem.hidden = !message; problem.replaceChildren(document.createTextNode(message ?? ''), query); }
  /** @param {Command} next */
  function update(next) { command = next; root.hidden = command.state.kind !== 'awaiting_approval'; controls(); }
  /** @param {string} message */
  async function reconcile(message) {
    try {
      const result = await request(wire.command, `/api/commands/${command.id}`); update(result);
      phase = 'idle'; report(result.state.kind === 'awaiting_approval' ? `${message}；记录仍待审批，请确认后重试。` : ''); query.hidden = true;
    } catch (error) { phase = 'uncertain'; report(`${message}；查询失败，保留原命令：${errorMessage(error)}`); query.hidden = false; }
    controls();
  }
  /** @param {Decision} decision */
  async function answer(decision) {
    if (phase !== 'idle' || command.state.kind !== 'awaiting_approval') return;
    phase = 'submitting'; controls();
    try { update(await request(wire.command, `/api/commands/${command.id}/decision`, { method: 'POST', body: { decision } })); }
    catch (error) { await reconcile(`审批响应未确认：${errorMessage(error)}`); }
    finally { if (phase === 'submitting') phase = 'idle'; controls(); }
  }
  query.addEventListener('click', () => { void reconcile('正在重新核对审批结果'); });
  root.addEventListener('compositionstart', () => { composing = true; }, true);
  root.addEventListener('compositionend', () => {
    composing = false;
    waitForKeyRelease = true;
  }, true);
  root.addEventListener('keyup', () => { waitForKeyRelease = false; }, true);
  root.addEventListener('keydown', event => {
    const allow = event.key === 'Enter';
    if (!allow && event.key !== 'Escape') return;
    if (event.defaultPrevented || !root.matches(':focus-within')) return;
    if (['Control', 'Meta', 'Alt', 'Shift'].some(key => event.getModifierState(key))) return;

    const path = event.composedPath();
    for (const node of path.slice(0, path.indexOf(root))) {
      if (!(node instanceof HTMLElement)) continue;
      if (node.matches('input, textarea, select, [contenteditable="true"], [contenteditable=""]')) return;
      if (allow && node.matches('button, a[href], [role="button"]')) return;
    }

    event.preventDefault();
    event.stopPropagation();
    if (event.repeat || composing || waitForKeyRelease || event.isComposing || event.keyCode === 229) return;
    void answer(allow ? 'allow_once' : 'deny');
  });
  update(initial); return { root, update };
}

/** @param {Command} record @returns {TerminalProps} */
export function commandTerminalProps(record) {
  const outcome = record.state.kind === 'finished' ? record.state.outcome : undefined;
  return { command: record.binding.command, cwd: record.binding.cwd, output: record.output.tail,
    running: ['launching', 'running'].includes(record.state.kind), background: record.state.kind === 'awaiting_approval',
    exitCode: outcome?.kind === 'exited' ? outcome.code : undefined,
    signal: outcome && outcome.kind !== 'exited' ? ({ denied: '已拒绝', timed_out: '已超时', cancelled: '已停止', interrupted: '已中断', spawn_failed: '启动失败', failed: '输出或进程管理失败' })[outcome.kind] : undefined };
}
