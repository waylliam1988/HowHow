/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('./dock.js').DockTab} DockTab */
/** @typedef {import('./dock.js').DockPane} DockPane */
/** @typedef {import('./dock.js').DocumentKind} DocumentKind */
/** @typedef {{pane:()=>DockPane | undefined, getSession:()=>Session|null,
 * open:(kind:DocumentKind, reference?:string, target?:string)=>unknown, openProjectFile:()=>unknown,
 * newTerminal:(shell?:string,target?:string)=>unknown,
 * title:(tab:Pick<DockTab,'kind'|'reference'|'title'>)=>string}} GuideOptions */
import * as wire from './contracts.js';
import { request, httpCode, httpStatus } from './api.js';
import { element, icon } from './dom.js';
import { menu, keys, iconButton } from './popups.js';
import { resolveShortcut, terminalShortcut } from './preferences.js';
import { errorMessage, optional, shape, string } from './validation.js';

const toolTitleFields = shape({ path: optional(string), command: optional(string), pattern: optional(string) });
/** @param {GuideOptions} options */
export function createRightbarGuide({ pane, getSession, open, openProjectFile, newTerminal, title }) {
  const root = element('div', 'guide-guide'); root.dataset.sidebarRightGuide = '';
  const hero = element('span', 'guide-hero'); hero.append(icon('compass', 56)); root.append(hero);
  /** @param {string} label @param {string} glyph @param {(event:MouseEvent)=>unknown} run @param {HTMLElement | string} [action] @param {string} [shortcut] */
  const entry = (label, glyph, run, action, shortcut) => {
    const button = element('button', action ? 'guide-entryMain button-button button-ghost' : 'guide-entry');
    button.type = 'button';
    button.addEventListener('click', run);
    const leading = element('span', 'guide-entryIcon');
    leading.append(icon(glyph, 22));
    const text = element('span', 'guide-entryText');
    const title = element('span', 'guide-entryTitle', label);
    const trailing = shortcut && keys(shortcut);
    if (trailing) {
      trailing.classList.add('guide-shortcut');
      button.setAttribute('aria-keyshortcuts', resolveShortcut(shortcut));
    }
    if (action) {
      const card = element('div', 'guide-entry guide-entryWithAction');
      const titleRow = element('span', 'guide-entryTitleRow');
      titleRow.append(title, action);
      text.append(titleRow);
      button.ariaLabel = label;
      card.append(button, leading, text);
      if (trailing) card.append(trailing);
      root.append(card);
    } else {
      text.append(title);
      button.append(leading, text);
      root.append(button);
    }
    return button;
  };
  entry('打开项目文件', 'folder-open', () => openProjectFile?.());
  entry('浏览项目文件', 'folder-open', () => open('files', '.'));
  const chooseShell = iconButton('chevron-down-outline', '选择 Shell', 'right-iconButton guide-entryAction');
  chooseShell.setAttribute('aria-haspopup', 'menu');
  chooseShell.ariaExpanded = 'false';
  entry('新建终端', 'terminal-outline', () => newTerminal(undefined, pane()?.id), chooseShell, terminalShortcut);
  async function chooseTerminalShell() {
    const discovery = new AbortController();
    const session = getSession()?.id;
    if (!session) return;
    const options = { align: /** @type {const} */ ('end') };
    menu(chooseShell, [{ label: '正在读取 Shell…', disabled: true }], {
      ...options, onClose: () => discovery.abort(),
    });
    try {
      const requestOptions = { signal: discovery.signal };
      const result = await request(wire.terminalShells, '/api/terminal-shells', requestOptions).catch(/** @param {unknown} error */ async (error) => {
        if (httpCode(error) !== 'InvalidAsset' && httpStatus(error) !== 404) throw error;
        const { shell } = await request(wire.bootstrap, '/api/bootstrap', requestOptions);
        return { shells: [{ id: 'default', title: ['PowerShell', shell?.version].filter(Boolean).join(' ') }], legacy: true };
      });
      if (discovery.signal.aborted || getSession()?.id !== session || !chooseShell.isConnected
          || chooseShell.closest('[hidden], [inert]')) return;
      const legacy = 'legacy' in result && result.legacy === true;
      const selected = legacy ? 'default' : localStorage.getItem('howhow.terminal-shell') ?? 'default';
      /** @type {import('./popups.js').MenuItem[]} */
      const choices = result.shells.map(shell => ({
        label: shell.title,
        checked: shell.id === selected,
        run: () => newTerminal(legacy ? undefined : shell.id, pane()?.id),
      }));
      if (legacy) choices.push({ label: '更新 HowHow 后端可选择其他 Shell', disabled: true });
      menu(chooseShell, choices.length ? choices : [{ label: '未找到可用 Shell', disabled: true }], options);
    } catch (error) {
      if (discovery.signal.aborted || getSession()?.id !== session || !chooseShell.isConnected
          || chooseShell.closest('[hidden], [inert]')) return;
      menu(chooseShell, [
        { label: `读取 Shell 失败：${errorMessage(error)}`, disabled: true },
        { label: '重试', run: () => void chooseTerminalShell() },
      ], options);
    }
  }
  chooseShell.addEventListener('click', () => void chooseTerminalShell());
  entry('会话信息', 'inspect-outline', () => open('info'));
  entry('文件改动', 'edit-outline', () => open('changes', '', pane()?.id));
  const tools = entry('工具结果与文件', 'inspect-outline', event => {
    const snapshot = getSession();
    if (!snapshot || !(event.currentTarget instanceof HTMLElement)) return;
    const blocks = snapshot.messages.flatMap(message => message.blocks).filter(block => block.kind === 'tool');
    /** @type {Set<string>} */
    const files = new Set([]);
    menu(event.currentTarget, blocks.length ? blocks.toReversed().flatMap(block => {
      const items = [{ label: title({ kind: 'tool', reference: block.id }), icon: 'inspect-outline', run: () => open('tool', block.id, pane()?.id) }];
      const path = toolTitleFields(block.result) ? block.result.path : undefined;
      if (block.name === 'read_file' && path && !files.has(path)) {
        files.add(path);
        items.unshift({ label: `文件 · ${path}`, icon: 'code-outline', run: () => open('file', path, pane()?.id) });
      }
      return items;
    }) : [{ label: '当前对话还没有工具结果', disabled: true }]);
  }); tools.dataset.guideTools = '';
  entry('上下文摘要', 'api-outline', event => {
    const snapshot = getSession();
    if (!snapshot || !(event.currentTarget instanceof HTMLElement)) return;
    const messages = snapshot.messages.filter(message => message.role === 'summary');
    menu(event.currentTarget, messages.length ? messages.toReversed().map((message, index) => ({ label: `上下文摘要 · ${messages.length - index}`, run: () => open('summary', message.id, pane()?.id) })) : [{ label: '当前对话还没有摘要', disabled: true }]);
  }); return { root };
}
