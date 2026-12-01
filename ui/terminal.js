import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { Terminal } from './assets/xterm/xterm.mjs';
import { FitAddon } from './assets/xterm-fit/addon-fit.mjs';
import { request, httpStatus, httpCode } from './api.js';
import { element, setText } from './dom.js';
import { preferences } from './preferences.js';

export const terminalClient = crypto.randomUUID();

/** @param {{ reference: string; }} tab */
/** @param {import('./dock.js').DockTab} tab @param {{onTitle:(title:string,agent:boolean)=>void,onAgentExit:()=>void,newTerminal:()=>unknown}} options */
export function createTerminalDocument(tab, { onTitle, onAgentExit, newTerminal }) {
  const root = element('div', 'howhow-terminal-document');
  const bar = element('div', 'howhow-terminal-status');
  bar.role = 'status';
  const status = element('span', '', '正在连接终端…');
  const button = /** @param {string} label */ (label) => {
    const node = element('button', 'button-button button-outline button-sm', label);
    node.type = 'button';
    return node;
  };
  const claim = button('接管输入');
  const reconnect = button('重新连接');
  const replace = button('新建终端');
  claim.hidden = reconnect.hidden = replace.hidden = true;
  bar.append(status, claim, reconnect, replace);
  const viewport = element('div', 'howhow-terminal-viewport');
  const problem = element('p', 'howhow-terminal-error');
  problem.role = 'alert';
  problem.hidden = true;
  root.append(bar, viewport, problem);
  const prefs = preferences();
  const terminal = new Terminal({
    cursorBlink: true, scrollback: 5000, fontSize: prefs.terminalSize,
    fontFamily: prefs.terminalFont || 'Consolas, monospace', disableStdin: true,
  });
  const fit = new FitAddon();
  terminal.loadAddon(fit);
  const path = '/api/terminals/' + tab.reference;
  const events = new AbortController();
  const { signal } = events;
  let mounted = false;
  let visible = false;
  let pending = false;
  /** @type {number | undefined} */
  let timer;
  let offset = 0;
  /** @type {Promise<unknown>} */ let writes = Promise.resolve();
  /** @type {'connecting'|'running'|'disconnected'|'exited'} */
  let phase = 'connecting';
  let writable = false;
  let agent = false;
  let lastInput = -Infinity;

  /**
   * @param {string | undefined} [action]
   * @param {unknown} [error]
   */
  function showError(action = '', error) {
    if (signal.aborted) return;
    problem.hidden = !error;
    setText(problem, !error ? '' : httpStatus(error) === 405
      ? `${action}失败。当前 HowHow 服务不支持此操作，请更新后重试。`
      : `${action}失败：${errorMessage(error)}`);
  }

  function theme() {
    const style = getComputedStyle(document.body);
    const fg = style.getPropertyValue('--howhow-label-primary').trim() || '#111';
    terminal.options.theme = { background: style.getPropertyValue('--howhow-bg-base').trim() || '#fff', foreground: fg, cursor: fg };
    terminal.options.fontSize = preferences().terminalSize;
    terminal.options.fontFamily = preferences().terminalFont || 'Consolas, monospace';
  }

  function resize() {
    if (!visible || !mounted) return;
    fit.fit();
    if (!writable || terminal.cols <= 1 || terminal.rows <= 1) return;
    void request(wire.terminalSized, path + '/size', {
      signal, method: 'PUT', body: { cols: Math.min(500, terminal.cols), rows: Math.min(500, terminal.rows), client: terminalClient },
    }).catch(() => { /* The next poll reconciles ownership and connection. */ });
  }

  /**
   * @param {string} next
   * @param {string | number | null | undefined} text
   */
  /** @param {'connecting'|'running'|'disconnected'|'exited'} next @param {string} text */
  function state(next, text, canWrite = false) {
    const admitted = next === 'running' && canWrite;
    const changedOwner = admitted && !writable;
    phase = next;
    writable = admitted;
    terminal.options.disableStdin = !writable && !agent;
    setText(status, text);
    bar.hidden = phase === 'running' && writable;
    claim.hidden = phase !== 'running' || writable;
    reconnect.hidden = phase !== 'disconnected';
    replace.hidden = phase !== 'exited';
    if (changedOwner) resize();
  }

  async function poll() {
    if (signal.aborted || !visible || pending) return;
    clearTimeout(timer);
    pending = true;
    let again = false;
    try {
      const value = await request(wire.terminalOutput, path + '?offset=' + offset + '&client=' + terminalClient, { signal });
      if (!value.state) throw new Error('终端状态不可用。');
      if (signal.aborted) return;
      if (value.title) onTitle(value.title, value.agent === true);
      if (value.truncated) terminal.writeln('\r\n[较早输出已裁剪]\r\n');
      const bytes = Uint8Array.from(atob(value.data), character => character.charCodeAt(0));
      if (bytes.length) terminal.write(bytes);
      offset = value.next;
      agent = value.agent === true && value.state.kind === 'running';
      if (value.state.kind === 'running') state('running', agent ? 'Agent · 输入即可接管' : value.writable ? '运行中' : '另一个窗口正在输入', value.writable);
      else if (value.state.kind === 'closing') state('connecting', '正在停止…');
      else state('exited', value.state.kind === 'exited' ? '已退出 · ' + value.state.code : value.state.kind === 'failed' ? value.state.message : '已停止');
      if (phase === 'exited' && value.agent) {
        onAgentExit();
        return;
      }
      again = phase !== 'exited' || bytes.length > 0;
    } catch (error) {
      if (signal.aborted) return;
      if (httpStatus(error) === 404 || httpCode(error) === 'TerminalNotFound') state('exited', '此终端已不可用');
      else state('disconnected', '终端连接已断开');
    } finally {
      pending = false;
      if (!signal.aborted && visible && again) timer = setTimeout(poll, 150);
    }
  }

  for (const type of ['keydown', 'beforeinput', 'paste', 'compositionend', 'drop', 'pointerdown']) {
    viewport.addEventListener(type, event => {
      if (!agent || !event.isTrusted) return;
      lastInput = performance.now();
    }, { capture: true, signal });
  }
  async function claimInput() {
    await request(wire.terminalClaimed, path + '/claim', { method: 'POST', body: { client: terminalClient }, signal });
    showError();
    agent = false;
    state('running', '运行中', true);
  }
  terminal.onData(data => {
    const protocolReply = /^\x1b\[(?:[IO]|[?>][0-9;]*c|[0-9]+;[0-9]+R)$/.test(data);
    if (!writable && !(agent && !protocolReply && performance.now() - lastInput < 250)) return;
    writes = writes.then(async () => {
      if (agent) await claimInput();
      await request(wire.terminalAccepted, path + '/input', { method: 'POST', signal, body: { data, client: terminalClient } });
    }).catch(/** @param {unknown} error */ (error) => { if (httpCode(error) !== 'TerminalInputOwned') showError('写入终端', error); });
  });
  reconnect.addEventListener('click', () => { showError(); void poll(); });
  replace.addEventListener('click', () => void newTerminal());
  claim.addEventListener('click', async () => {
    claim.disabled = true;
    try {
      await claimInput();
      terminal.focus();
    } catch (error) { showError('接管输入', error); }
    finally { claim.disabled = false; }
  });
  const observer = new ResizeObserver(resize);
  observer.observe(viewport);
  window.addEventListener('howhow-theme', theme, { signal });
  window.addEventListener('howhow-preferences', () => { theme(); resize(); }, { signal });
  return {
    root,
    /** @param {boolean} shown */
    visible(shown) {
      visible = shown;
      clearTimeout(timer);
      if (!shown) return;
      if (!mounted) { terminal.open(viewport); mounted = true; theme(); }
      requestAnimationFrame(resize);
      void poll();
    },
    refresh: poll,
    dispose() {
      events.abort();
      clearTimeout(timer);
      observer.disconnect();
      terminal.dispose();
    },
  };
}
