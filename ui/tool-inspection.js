/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').ToolBlock} ToolBlock */
/** @typedef {import('../types/contracts.js').Command} Command */
/** @typedef {import('../types/contracts.js').OutputPage} OutputPage */
/** @typedef {{output_id: string, offset: number, limit?: number}} OutputRequest */
/** @typedef {ToolBlock & {command?: Command, permissions?: Session['permissions']}} DisplayTool */
import * as wire from './contracts.js';
import { errorMessage, isRecord, storedValue } from './validation.js';
import { humanError } from './errors.js';
import { element, icon, setText, copyButton } from './dom.js';
import { highlightTokens, tokenSpans, languageForHint } from './highlight.js';
import { createCodeToolbar } from './code-card.js';
import { renderDiffCard, renderInlineDiff } from './changes.js';
import { request } from './api.js';
import { createTerminal, commandTerminalProps } from './commands.js';
import { renderAnsiOutput } from './ansi.js';
import { tip } from './popups.js';
import { uiStorage } from './ui-state.js';
import { fileButton, openFileFrom } from './file-links.js';
/** @param {import('../types/contracts.js').FileRead} result */
function readCard(result) {
  const root = element('div', 'card-card read-block row-readBody'); root.dataset.read = ''; root.dataset.codeWrap = 'false';
  const lines = result.content.replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n');
  const lang = languageForHint(result.path?.split('.').pop());
  const first = result.range?.start_line ?? 1;
  const digits = Math.max(3, String(first + lines.length - 1).length);
  root.style.setProperty('--read-line-numbers', `${digits}ch`);
  const header = createCodeToolbar({ language: lang, title: result.path, copyText: result.content, wrapped: false,
    onTitle: () => openFileFrom(root, result.path, first),
    onWrap: enabled => { root.dataset.codeWrap = String(enabled); } });
  const body = element('div', 'card-body'); root.append(header, body);
  const storageKey = `howhow.read.${result.read_reference ?? result.output_id}`;
  let expanded = uiStorage.getItem(storageKey) === 'expanded';
  /** @type {Awaited<ReturnType<typeof highlightTokens>>} */ let tokens;
  function render() {
    body.replaceChildren();
    lines.forEach((/** @type {string | number | null | undefined} */ text, /** @type {number} */ index) => {
      if (!expanded && lines.length > 16 && index >= 8 && index < lines.length - 8) {
        if (index === 8) {
          const toggle = element('button', 'read-expand', `展开 ${lines.length - 16} 行`);
          toggle.addEventListener('click', () => { expanded = true; uiStorage.setItem(storageKey, 'expanded'); render(); }); body.append(toggle);
        }
        return;
      }
      const line = element('div', 'read-line');
      const gutter = element('span', 'read-gutter', first + index);
      const content = element('span', 'read-content', text);
      const highlighted = tokens?.[index];
      if (highlighted) content.replaceChildren(tokenSpans(highlighted));
      gutter.ariaHidden = 'true'; line.append(gutter, content); body.append(line);
      if (expanded && lines.length > 16 && index === 7) {
        const toggle = element('button', 'read-expand', '收起'); toggle.addEventListener('click', () => { expanded = false; uiStorage.setItem(storageKey, 'collapsed'); render(); }); body.append(toggle);
      }
    });
  }
  render();
  void highlightTokens(lines.join('\n'), lang).then(highlighted => { if (highlighted) { tokens = highlighted; render(); } }).catch(/** @param {unknown} error */ (error) => { tip(root, `高亮失败：${errorMessage(error)}`); });
  return root;
}

/** @param {import('../types/contracts.js').SearchResult} result */
function searchCard(result) {
  const root = element('div', 'search-block row-searchBody');
  const status = result.complete ? '' : ' · 搜索未完成';
  const reason = result.complete ? '' : result.errors?.length || result.errors_truncated ? ' · 有读取错误'
    : result.truncation ? ' · 结果已截断' : '';
  const header = element('div', 'search-header');
  header.append(element('span', 'search-summary', `${result.matches.length} 处匹配${status}${reason}`), copyButton(JSON.stringify(result.matches, null, 2), 'search-copyButton'));
  const body = element('div', 'search-body');
  /** @type {Map<string, import('../types/contracts.js').SearchResult['matches']>} */ const groups = new Map([]);
  result.matches.forEach(match => {
    const items = groups.get(match.path) ?? [];
    items.push(match);
    groups.set(match.path, items);
  });
  for (const [path, matches] of groups) {
    const button = element('button', 'search-fileHeader'); button.append(element('span', 'search-filePath', path), element('span', 'search-fileCount', matches.length));
    button.ariaExpanded = 'true'; const group = element('div');
    for (const match of matches) { const line = element('div', 'search-line'); line.append(fileButton(path, match.line, 'search-lineNumber', `${match.line}: `), document.createTextNode(match.content)); group.append(line); }
    button.addEventListener('click', () => { group.hidden = !group.hidden; button.ariaExpanded = String(!group.hidden); }); body.append(button, group);
  }
  root.append(header, body); return root;
}

/** @param {DisplayTool} block @param {(page: OutputRequest) => Promise<OutputPage>} readOutput */
export function renderToolInspection(block, readOutput) {
  const root = element('div', 'tool-inspection');
  const details = element('div', 'details-root'); details.dataset.inspect = ''; details.dataset.caption = '';
  const list = element('ul', 'details-list'); const item = element('li', 'details-item');
  const heading = element('div', 'details-heading');
  const title = element('span', 'details-text'); const badge = element('span', 'details-badge');
  heading.append(title, badge); const fields = element('dl', 'details-fields');
  const description = element('p', 'details-description');
  item.append(heading, fields, description); list.append(item); details.append(list); root.append(details);
  const metadata = element('div', 'detail-metadata');
  const argumentsNode = element('pre', 'output-page');
  const matching = element('pre', 'detail-metadata');
  const live = element('pre', 'output-page'); live.dataset.inspectionLiveOutput = '';
  let liveTail = '';
  /**
   * @param {string} label
   * @param {(HTMLDivElement | HTMLPreElement)[]} children
   */
  function group(label, ...children) {
    const node = element('details', 'details-group'); const summary = element('summary');
    summary.append(icon('chevron-right-outline', 14), document.createTextNode(label));
    node.append(summary, ...children); node.open = true; root.append(node); return node;
  }
  group('调用参数', metadata, argumentsNode, matching); root.append(live);
  const preview=element('div','details-body');preview.dataset.inspectionPreview='';root.append(preview);
  /** @type {string | undefined} */
  let previewSignature;
  /** @type {ReturnType<typeof createTerminal> | undefined} */ let terminal;
  const body = element('pre', 'output-page'); body.dataset.inspectionSavedOutput = ''; const saved = group('已保存结果', body);
  /** @type {string | undefined} */ let outputId;
  let commandOutput = false;
  let savedLog = '';
  /** @type {OutputRequest | null | undefined} */ let next;
  const loader = element('button', 'quiet', '读取已保存输出'); loader.type = 'button';
  const problem = element('div', 'detail-metadata'); problem.role = 'status';
  async function load() {
    const requestedPage = next;
    if (loader.disabled || !requestedPage) return;
    loader.disabled = true; setText(problem, '');
    try {
      const page = await readOutput(requestedPage);
      if (next !== requestedPage) return;
      if (commandOutput) {
        const log = savedLog + page.content;
        renderAnsiOutput(body, log);
        savedLog = log;
      } else {
        body.append(document.createTextNode(page.content));
      }
      next = page.next; loader.hidden = !next; setText(loader, '继续读取输出');
    } catch (error) {
      if (next !== requestedPage) return;
      setText(problem, `读取失败，可重试：${errorMessage(error)}`);
    }
    loader.disabled = false;
  }
  loader.addEventListener('click', () => { void load(); }); saved.append(loader, problem);
  /** @type {string} */
  let fieldSignature;
  /** @param {DisplayTool} value */
  function update(value) {
    const result = wire.toolDetails(value.result) ? value.result : undefined;
    const search = wire.searchResult(value.result) ? value.result : undefined;
    /** @type {Record<string, string>} */
    const names = { read_file: '读取文件', grep: '搜索内容', glob: '查找文件', write_file: '创建文件', edit: '编辑文件', delete_file: '删除文件', run: '执行命令', read_output: '读取输出' };
    const outcome = value.command?.state.kind === 'finished' ? value.command.state.outcome : undefined;
    const state = outcome?.kind === 'exited' ? (outcome.code === 0 ? 'ok' : 'error') : outcome?.kind ?? value.command?.state.kind ?? value.state;
    const labels = { preparing: '准备中', launching: '正在启动', stopped: '已停止', pending: '等待执行', running: '执行中', succeeded: '已完成', completed: '已完成', ok: '已完成', failed: '失败', spawn_failed: '启动失败', error: '失败', awaiting_approval: '等待审批', finished: '已结束', cancelled: '已停止', interrupted: '已中断', timed_out: '已超时', denied: '未获批准', proposed: '准备中', done: '已完成' };
    setText(title, names[value.name] ?? value.name); setText(badge, labels[state] ?? state);
    badge.dataset.tone = ['failed','spawn_failed','error'].includes(state) ? 'error' : ['running','pending','preparing','launching','awaiting_approval'].includes(state) ? 'info' : ['cancelled','interrupted','timed_out','stopped','denied'].includes(state) ? 'warning' : 'success';
    const signature = JSON.stringify([value.arguments, result?.range, result?.version]);
    if (signature !== fieldSignature) {
      fieldSignature = signature; fields.replaceChildren();
      const args = storedValue(value.arguments, isRecord) ?? {};
      /** @type {Record<string, string>} */
      const labels = { path: '文件', offset: '起始行', limit: '读取上限', pattern: '匹配模式', command: '命令', cwd: '工作目录', timeout_seconds: '超时秒数', version: '文件版本', read_reference: '读取引用', content: '内容', replacements: '替换项' };
      if (value.name !== 'read_file') labels.offset = value.name === 'read_output' ? '字节偏移' : '结果偏移';
      for (const [key, content] of Object.entries(args)) {
        const row = element('div', 'details-field'); const body = element('dd');
        if (key === 'path' && typeof content === 'string') body.append(fileButton(content, result?.range?.start_line));
        else body.textContent = typeof content === 'string' ? content : JSON.stringify(content, null, 2) ?? '';
        row.append(element('dt', '', labels[key] ?? key), body); fields.append(row);
      }
    }
    const range = result?.range;
    setText(description, result?.error ? humanError(typeof result.error === 'string' ? result.error : result.error.message) : range ? `第 ${range.start_line}–${range.end_line} 行 · ${result?.file_bytes ?? range.end_byte} bytes` : result?.notice ?? '原始参数和已保存结果可在下方检查。');
    setText(metadata, `${value.name} · ${value.state}${value.command ? ` · ${value.command.state.kind}` : ''} · ${value.call_id}`);
    setText(argumentsNode, value.arguments);
    const editMatch = value.name === 'edit' ? matchLabels(value.result) : '';
    const matchText = editMatch ? `匹配方式 · ${editMatch}`
      : search?.matches.length ? JSON.stringify(search.matches, null, 2) : '';
    matching.hidden = !matchText;
    setText(matching, matchText);
    const progress = value.command?.output;
    live.hidden = !progress;
    const tail = progress?.tail ?? '';
    if (tail !== liveTail) {
      renderAnsiOutput(live, tail);
      liveTail = tail;
    }
    if(value.command){if(!terminal){terminal=createTerminal(commandTerminalProps(value.command),{maxLines:Infinity});preview.replaceChildren(terminal.root);}terminal.update(commandTerminalProps(value.command));}
    else {
      const signature=JSON.stringify([value.name,value.result,value.metadata?.change]);
      if(signature!==previewSignature){previewSignature=signature;preview.replaceChildren();
        if(value.name === 'read_file' && wire.fileRead(value.result))preview.append(readCard(value.result));
        else if(value.name === 'grep' && search) preview.append(searchCard(search));
        else if(value.metadata?.change)preview.append(renderDiffCard(value.metadata.change,{maxLines:80}));
        else if(wire.fileDiff(value.result))preview.append(renderDiffCard(value.result,{maxLines:80}));
        else if(value.name==='edit'){const args = storedValue(value.arguments, wire.toolArguments);for(const replacement of args?.replacements??[]){const section=element('section','details-group');section.append(element('h4','','修改前'),element('pre','output-page',replacement.old_string),element('h4','','修改后'),element('pre','output-page',replacement.new_string));preview.append(section);}}
      }
    }
    const currentOutput = value.command
      ? (value.command.state.kind === 'finished' ? value.command.output_id : undefined)
      : value.output_id ?? undefined;
    const isCommandOutput = Boolean(value.command);
    if (currentOutput !== outputId || isCommandOutput !== commandOutput) {
      outputId = currentOutput;
      commandOutput = isCommandOutput;
      savedLog = '';
      body.replaceChildren();
      loader.disabled = false;
      setText(loader, '读取已保存输出');
      setText(problem, '');
      next = currentOutput ? { output_id: currentOutput, offset: 0, limit: 16384 } : undefined;
      if (next) {
        loader.hidden = false;
        void load();
      }
    }
    if (!currentOutput) {
      loader.hidden = true;
      setText(body, value.command && value.command.state.kind !== 'finished' ? '命令结束后读取完整的已保存输出。' : JSON.stringify(value.result ?? null, null, 2));
    }
  }
  update(block);
  return Object.assign(root, { update });
}

/** @param {unknown} result */
function matchLabels(result) {
  if (!wire.editMatches(result)) return '';
  return result.matches.map(match => match.kind === 'uniform_space_indent'
    ? `统一空格缩进偏移 ${match.delta >= 0 ? '+' : ''}${match.delta}`
    : ({ exact: '精确匹配', line_end_whitespace: '行尾空白匹配', full_content: '完整覆盖' })[match.kind]).join(' · ');
}

/** @param {DisplayTool} block @param {(block: DisplayTool) => unknown} openTool */
export function toolDetails(block, openTool) {
  const wrap = element('div', 'row-bodyWrap');
  const result = block.result;
  const change = block.metadata?.change;
  const editMatch = block.name === 'edit' ? matchLabels(result) : '';
  if (editMatch) wrap.append(element('div', 'detail-metadata', `匹配方式 · ${editMatch}`));
  /** @type {((command: Command, permissions?: Session['permissions']) => void) | undefined} */ let updateCommand;
  const initialCommand = block.command;
  if (initialCommand) {
    const terminal = createTerminal(commandTerminalProps(initialCommand), { maxLines: Infinity });
    const metadata = element('div', 'detail-metadata');
    const revoke = element('button', 'quiet', '撤销本会话精确许可'); revoke.type = 'button';
    revoke.addEventListener('click', async () => {
      revoke.disabled = true;
      try { await request(wire.revoked, `/api/commands/${initialCommand.id}/revoke-permission`, { method: 'POST' }); revoke.hidden = true; }
      catch (error) { setText(metadata, `撤销响应未确认，请刷新查询当前许可：${errorMessage(error)}`); }
      finally { revoke.disabled = false; }
    });
    updateCommand = (command, permissions) => {
      terminal.update(commandTerminalProps(command));
      /** @type {string[]} */
      const warnings = [];
      if (command.output.truncated) warnings.push('日志超过 8 MiB，已保存前缀和当前尾部；其余输出仍持续排空。');
      if (command.output.encoding_loss) warnings.push('部分输出不是 UTF-8，替换字符已明确记录。');
      if (command.state.kind === 'finished' && 'message' in command.state.outcome) warnings.push(command.state.outcome.message);
      setText(metadata, warnings.join(' ')); metadata.hidden = !warnings.length;
      revoke.hidden = !(permissions ?? []).some(permission => permission.command_id === command.id);
    };
    wrap.append(terminal.root, metadata, revoke); updateCommand(initialCommand, block.permissions);
  }
  else if (change) {
    if (change.eligibility === 'externally_modified') wrap.append(element('div', 'detail-metadata', '含外部修改，无法自动 Undo；diff 包含中间外部变化。'));
    wrap.append(renderInlineDiff(change, { maxLines: 9 }));
  }
  else if (block.name === 'read_file' && wire.fileRead(result)) wrap.append(readCard(result));
  else if (block.name === 'grep' && wire.searchResult(result)) wrap.append(searchCard(result));
  else if (block.name === 'glob' && wire.fileList(result)) {
    const root = element('div', 'details-root'); root.dataset.compact = '';
    const list = element('ul', 'details-list');
    for (const entry of result.entries) {
      const item = element('li', 'details-item'); const heading = element('div', 'details-heading');
      heading.append(element('span', 'details-text', entry.path), element('span', 'details-statusText', entry.kind === 'directory' ? '目录' : '文件'));
      item.append(heading); list.append(item);
    }
    if (!result.entries.length) root.append(element('p', 'details-empty', result.complete ? '没有匹配的文件或目录' : '搜索未完成，暂未找到匹配项'));
    else root.append(list);
    if (!result.complete) root.append(element('p', 'detail-metadata', `结果不完整（${result.truncation.join('、')}）。请缩小搜索范围。`));
    wrap.append(root);
  }
  else {
    const card = element('div', 'row-ioCard');
    for (const [label, text] of [['输入', block.arguments], ['输出', result ? JSON.stringify(result, null, 2) : '等待结果…']]) {
      const section = element('div', 'row-ioSection'); section.append(element('span', 'row-ioLabel', label), element('span', 'row-ioText', text)); card.append(section);
    }
    wrap.append(card);
  }
  if (openTool) {
    const inspect = element('button', 'row-inspectButton'); inspect.type = 'button';
    inspect.append(icon('inspect-outline', 12), document.createTextNode('查看详情'));
    inspect.addEventListener('click', () => openTool(block)); wrap.append(inspect);
  }
  return { root: wrap, updateCommand };
}
