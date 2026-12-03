/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Run} Run */
/** @typedef {import('../types/contracts.js').Changes} Changes */
/** @typedef {{kind:'add'|'del'|'context'|'gap'|'hunk'|'path'|'empty',text:string,old?:number|undefined,next?:number|undefined}} DiffRow */
/** @typedef {{path:string,diff:string,before_version?:string|null,after_version?:string|null}} DiffSource */
/** @typedef {{panel:HTMLElement,getSession:()=>Session|null,notify:(message:string)=>void,isVisible:()=>boolean,
 * onSelectRun:(id:string)=>void,onContentReady:()=>void,fixedRunId?:string}} ChangeOptions */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { uiStorage } from './ui-state.js';
import { request } from './api.js';
import { element, setText, icon, requiredElement } from './dom.js';
import { createCodeToolbar } from './code-card.js';
import { highlightTokens, tokenSpans, languageForHint } from './highlight.js';
import { fileButton } from './file-links.js';
import { dismissPopup, hoverCard, menu, tip } from './popups.js';

/** @param {{ diff: string; }} file */
export function diffRows(file) {
  /** @type {DiffRow[]} */
  const rows = []; let old = 0; let next = 0;
  for (const line of file.diff.split('\n')) {
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    if (hunk) { old = Number(hunk[1]); next = Number(hunk[2]); rows.push({kind:'hunk',text:line}); continue; }
    if (!rows.length) continue;
    if (line.startsWith('\\ No newline')) { rows.push({kind:'gap',text:'此行末尾无换行'}); continue; }
    if (line.startsWith('+')) rows.push({kind:'add',text:line.slice(1).replace(/\r$/, ''),next:next++});
    else if (line.startsWith('-')) rows.push({kind:'del',text:line.slice(1).replace(/\r$/, ''),old:old++});
    else if (line.startsWith(' ')) rows.push({kind:'context',text:line.slice(1).replace(/\r$/, ''),old:old++,next:next++});
  }
  return rows;
}

/** @param {DiffSource} file */
export function renderInlineDiff(file, { maxLines = 16 } = {}) {
  const root = element('div', 'card-card diff-block row-diffBody');
  root.dataset.diff = '';
  root.dataset.codeWrap = 'false';
  /** @type {DiffRow[]} */
  const rows = [];
  if (file.path) rows.push({ kind: 'path', text: file.path });
  let firstHunk = true;
  for (const row of diffRows(file)) {
    if (row.kind === 'hunk') {
      if (!firstHunk) rows.push({ kind: 'gap', text: '⋯' });
      firstHunk = false;
    } else rows.push(row);
  }
  /** @type {Partial<Record<DiffRow['kind'], string>>} */
  const prefix = { add: '+ ', del: '- ', context: '  ' };
  const copyText = rows.map(row => (prefix[row.kind] ?? '') + row.text).join('\n');
  root.append(createCodeToolbar({
    language: languageForHint(file.path?.split('.').pop()),
    copyText,
    wrapped: false,
    onWrap: enabled => { root.dataset.codeWrap = String(enabled); },
  }));
  const body = element('div', 'diff-body');
  root.append(body);
  let expanded = false;
  function draw() {
    const hidden = rows.length - maxLines;
    /** @param {DiffRow} row */
    const rowNode = row => element('div', `diff-line diff-${row.kind}`, row.text);
    const head = Math.ceil(maxLines / 2);
    const tail = maxLines - head;
    const folded = hidden > 0 && !expanded;
    body.replaceChildren(...(folded ? rows.slice(0, head) : rows).map(rowNode));
    if (hidden <= 0) return;
    const toggle = element('button', 'diff-expand', expanded ? '收起' : `展开 ${hidden} 行`);
    toggle.type = 'button';
    toggle.ariaExpanded = String(expanded);
    toggle.addEventListener('click', () => {
      expanded = !expanded;
      draw();
      body.querySelector('button')?.focus({ preventScroll: true });
    });
    body.append(toggle);
    if (folded && tail > 0) body.append(...rows.slice(-tail).map(rowNode));
  }
  draw();
  return root;
}

/** @typedef {{ start:number, end:number, delta:number, busy:boolean, error:string }} ContextGap */
/** @typedef {{side:'old'|'new',number:number,text:string}} DiffLine */
/** @param {DiffSource} file @param {{maxLines?:number,loadContext?:(line:number,limit:number)=>Promise<string[]>,
 * sideBySide?:boolean,wrapLines?:boolean,onLine?:(anchor:HTMLButtonElement,line:DiffLine)=>void}} [options] */
export function renderDiffCard(file, { maxLines = 16, loadContext, sideBySide = false, wrapLines = false, onLine } = {}) {
  const root = element('div', 'card-card diff-block row-diffBody compare-root');
  root.dataset.codeWrap = String(wrapLines);
  root.dataset.diff = '';
  const rows = diffRows(file); const language = languageForHint(file.path?.split('.').pop());
  /** @type {Map<DiffRow,ContextGap>} */ const gaps = new Map([]);
  /** @type {Map<DiffRow,DiffRow[]>} */ const contextRows = new Map([]);
  if (loadContext) {
    let oldEnd = 1;
    let newEnd = 1;
    const hunks = rows.filter(row => row.kind === 'hunk');
    for (const row of hunks) {
      const [, oldStart, oldCount, newStart, newCount] = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(row.text) ?? [];
      const oldLength = Number(oldCount ?? 1);
      const newLength = Number(newCount ?? 1);
      const oldLine = Number(oldStart) + (oldLength === 0 ? 1 : 0);
      const newLine = Number(newStart) + (newLength === 0 ? 1 : 0);
      if (newLine > newEnd) gaps.set(row,{ start:newEnd, end:newLine, delta:oldEnd-newEnd, busy:false, error:'' });
      oldEnd = oldLine + oldLength;
      newEnd = newLine + newLength;
    }
    if (hunks.length) {
      /** @type {DiffRow} */ const tail = { kind:'gap', text:'' };
      rows.push(tail);
      gaps.set(tail,{ start:newEnd, end:Infinity, delta:oldEnd-newEnd, busy:false, error:'' });
    }
  }
  let split = sideBySide;
  let wrapped = wrapLines;
  /** @type {Map<DiffRow, import('./assets/shiki/core.mjs').Token[] | undefined> | undefined} */ let tokens;
  const storageKey = `howhow.diff.${JSON.stringify([file.path, file.before_version, file.after_version, maxLines])}`;
  let expanded = uiStorage.getItem(storageKey) === 'expanded';
  const header = createCodeToolbar({language, copyText:file.diff, wrapped,
    onWrap: enabled => {
      wrapped = enabled;
      root.dataset.codeWrap = String(enabled);
      if (split) render();
      else body.toggleAttribute('data-review-wrap', enabled);
    }});
  const switcher = element('button','card-action');switcher.type='button';switcher.ariaLabel='并排比较';tip(switcher,'并排比较');switcher.append(icon('dock-split',14));
  switcher.ariaPressed = String(split);
  switcher.addEventListener('click',()=>{split=!split;switcher.ariaPressed=String(split);tip(switcher,split?'统一比较':'并排比较');render();});header.querySelector('.card-actions')?.prepend(switcher);
  const body = element('div', 'diff-body compare-body'); root.append(header,body);
  /** @param {ContextGap} gap @param {DiffRow} row */
  function contextButton(gap, row) {
    const count = Math.min(20, gap.end - gap.start);
    const button = element('button','git-context-expand', gap.busy ? '正在读取…' : `展开 ${count} 行上下文`);
    button.type = 'button';
    button.disabled = gap.busy;
    if (gap.error) button.append(element('span','git-context-error',gap.error));
    button.addEventListener('click', async () => {
      if (!loadContext || gap.busy) return;
      gap.busy = true;
      gap.error = '';
      button.disabled = true;
      button.textContent = '正在读取…';
      try {
        const lines = await loadContext(gap.start,count);
        /** @type {DiffRow[]} */
        const added = lines.map((text,index) => ({ kind:'context',text,
          old:gap.start+index+gap.delta,next:gap.start+index }));
        contextRows.set(row,[...contextRows.get(row) ?? [],...added]);
        gap.start += lines.length;
        if (lines.length < count) gap.end = gap.start;
      } catch (error) {
        gap.error = errorMessage(error);
      } finally {
        gap.busy = false;
        render();
      }
    });
    return button;
  }
  /** @param {DiffRow} row @param {DiffLine['side']} side */
  function lineNumber(row, side) {
    const number = side === 'old' ? row.old : row.next;
    const className = 'howhow-diff-number compare-number';
    if (!onLine || number === undefined) return element('span', className, number ?? '');
    const button = element('button', className, number);
    button.type = 'button';
    button.ariaLabel = `选择${side === 'old' ? '修改前' : '修改后'}第 ${number} 行`;
    button.ariaHasPopup = 'menu';
    button.ariaExpanded = 'false';
    button.addEventListener('click', () => onLine(button, { side, number, text: row.text }));
    return button;
  }

  /** @param {DiffRow} row @param {DiffLine['side']} [side] */
  function line(row, side) {
    if(['hunk','gap'].includes(row.kind))return element('div',`diff-line diff-${row.kind} compare-hunkHeader`,row.text);
    const node=element('div',`diff-line diff-${row.kind} compare-${side?'sideLine':'line'} compare-${row.kind}`);
    node.append(lineNumber(row, side ?? 'old'));
    if (!side) {
      node.append(lineNumber(row, 'new'), element('span', 'compare-sign', row.kind === 'add' ? '+' : row.kind === 'del' ? '−' : ''));
    }
    const text = element('span', 'howhow-diff-source compare-text', row.text);
    const highlighted = tokens?.get(row);
    if (highlighted) text.replaceChildren(tokenSpans(highlighted));
    node.append(text);
    return node;
  }

  function render() {
    body.replaceChildren();root.dataset.diffLayout=split?'split':'unified';body.dataset.reviewView=split?'split':'unified';body.toggleAttribute('data-review-wrap',wrapped);
    const capped=rows.length>maxLines&&!expanded;
    /** @type {DiffRow[]} */
    const visible=capped?[...rows.slice(0,Math.ceil(maxLines/2)),{kind:'gap',text:`… ${rows.length-maxLines} 行 …`},...rows.slice(-Math.floor(maxLines/2))]:rows;
    const displayRows = visible.flatMap(row => [...contextRows.get(row) ?? [],row]);
    if(split){
      const left = element('div', 'howhow-diff-side compare-column');
      const right = element('div', 'howhow-diff-side compare-column');
      const grid = element('div', 'howhow-diff-split compare-columns');
      /** @param {HTMLElement} before @param {HTMLElement} after */
      function appendPair(before, after) {
        if (wrapped) grid.append(before, after);
        else {
          left.append(before);
          right.append(after);
        }
      }
      let index = 0;
      while (index < displayRows.length) {
        const row = displayRows[index];
        if (!row) break;
        const gap = gaps.get(row);
        if (gap && gap.start < gap.end) {
          appendPair(contextButton(gap, row), element('div', 'git-context-spacer'));
        }
        if (gap && !row.text) { index++; continue; }
        if (row.kind === 'del' || row.kind === 'add') {
          /** @type {DiffRow[]} */ const removed = [];
          /** @type {DiffRow[]} */ const added = [];
          for (let change = displayRows[index]; change && (change.kind === 'del' || change.kind === 'add'); change = displayRows[++index]) {
            (change.kind === 'del' ? removed : added).push(change);
          }
          for (let offset = 0; offset < Math.max(removed.length, added.length); offset++) {
            const empty = /** @type {const} */ ({ kind: 'empty', text: '' });
            appendPair(line(removed[offset] ?? empty, 'old'), line(added[offset] ?? empty, 'new'));
          }
        } else {
          appendPair(line(row, 'old'), line(row, 'new'));
          index++;
        }
      }
      if (!wrapped) grid.append(left, right);
      body.append(grid);
    } else for (const row of displayRows) {
      const gap = gaps.get(row);
      if (gap && gap.start < gap.end) body.append(contextButton(gap,row));
      if (!gap || row.text) body.append(line(row));
    }
    if(rows.length>maxLines){const toggle=element('button','diff-expand',expanded?'收起':`展开 ${rows.length-maxLines} 行`);toggle.type='button';toggle.addEventListener('click',()=>{expanded=!expanded;uiStorage.setItem(storageKey,expanded?'expanded':'collapsed');render();});body.append(toggle);}
  }
  render();
  void highlightTokens(rows.map(row=>row.text).join('\n'),language).then(result=>{if(!result)return;tokens=new Map(rows.map((row,index)=>[row,result[index]]));if(!root.contains(getSelection()?.anchorNode ?? null) && !root.contains(document.activeElement))render();});
  return Object.assign(root, {
    /** @param {boolean} sideBySide @param {boolean} wrapLines */
    setDiffView(sideBySide, wrapLines) {
      if (split === sideBySide && wrapped === wrapLines) return;
      split = sideBySide;
      wrapped = wrapLines;
      switcher.ariaPressed = String(split);
      root.dataset.codeWrap = String(wrapped);
      render();
    },
  });
}

/** @param {Run} run @param {(id:string, path?:string) => unknown} openChanges */
export function createChangeSummary(run, openChanges) {
  const root=element('div','changed-card');root.dataset.changedFiles='';
  /** @type {Changes | undefined} */ let data;
  let expanded = false;
  const header=element('button','changed-header');header.type='button';const title=element('span','changed-title',`${run.files.length} 个文件已修改`);const stat=element('span','changed-stat');header.append(title,stat);header.addEventListener('click',()=>openChanges?.(run.id));
  const list=element('ul','changed-list');const toggle=element('button','changed-toggle');toggle.type='button';root.append(header,list,toggle);
  /** @param {{path:string}} file */
  function preview(file){const host=element('div','howhow-change-hover');if(data){host.append(renderInlineDiff(data.files.find(row=>row.path===file.path)??{path:file.path,diff:''},{maxLines:16}));}else host.textContent='正在读取差异…';return host;}
  function draw(){list.replaceChildren();const files=data?.files??run.files;stat.textContent=data?`+${data.files.reduce((sum,f)=>sum+f.added,0)}  −${data.files.reduce((sum,f)=>sum+f.removed,0)}`:'';
    for(const file of expanded?files:files.slice(0,4)){const item=element('li');const button=element('button','changed-row');button.type='button';button.append(element('span','changed-path',file.path),element('span','changed-counts','added' in file ? `+${file.added} −${file.removed}` : ''));button.addEventListener('click',()=>openChanges?.(run.id,file.path));hoverCard(button,()=>preview(file));item.append(button);list.append(item);}
    toggle.hidden=files.length<=4;toggle.textContent=expanded?'收起':`查看全部 ${files.length} 个文件`;toggle.ariaExpanded=String(expanded);
  }
  toggle.addEventListener('click',()=>{expanded=!expanded;draw();});draw();
  void request(wire.changes, `/api/runs/${run.id}/changes`).then(value=>{data=value;draw();}).catch(/** @param {unknown} error */ (error)=>{stat.textContent=errorMessage(error);});return root;
}

/** @param {ChangeOptions} options */
export function createChanges({ panel, getSession, notify, isVisible, onSelectRun, onContentReady, fixedRunId }) {
  const choose = requiredElement('[data-changes="changes-run"]', HTMLButtonElement, panel);
  const choiceLabel = requiredElement('span', HTMLElement, choose);
  const label = requiredElement('[data-changes="changes-run-label"]', HTMLElement, panel);
  const actions = requiredElement('[data-changes="changes-actions"]', HTMLElement, panel);
  const body = requiredElement('[data-changes="changes-body"]', HTMLElement, panel);
  const notice = requiredElement('[data-changes="changes-notice"]', HTMLElement, panel);
  const undo = requiredElement('[data-changes="undo-run"]', HTMLButtonElement, panel);
  const status = requiredElement('[data-changes="changes-status"]', HTMLElement, panel);
  const refresh = requiredElement('[data-changes="refresh-changes"]', HTMLButtonElement, panel);
  choose.append(icon('chevron-down-outline', 12));
  refresh.append(icon('refresh-outline', 14));
  tip(refresh, '重新检查文件状态与差异', 'Ctrl+Alt+R');
  tip(undo, '恢复本轮跟踪的文件工具改动；外部修改会跳过。');
  /** @type {{kind:'closed'} | {kind:'loading'|'failed'|'undoing'|'ready',runId:string}} */
  let state = { kind: 'closed' };
  let generation = 0;
  /** @type {string | undefined} */
  let lastSignature;
  /** @type {number | undefined} */
  let timer;
  /** @type {string | undefined} */
  let lastSessionId;
  /** @type {string | undefined} */
  let rendered;
  /** @type {{id:string,label:string}[]} */
  let choices = [];
  /** @type {string | undefined} */
  let selectedRunId;

  function closeRunMenu() {
    if (choose.ariaExpanded === 'true') dismissPopup();
  }

  function refreshChoices() {
    const session = getSession(); if (!session) return;
    const next = session.runs.flatMap((run, index) => !run.files?.length ? [] : [
      { id: run.id, label: `第 ${index + 1} 轮改动 · ${run.files.length} 个文件` },
    ]).reverse();
    if (choose.ariaExpanded === 'true' && (next.length !== choices.length || next.some((choice, index) =>
      choice.id !== choices[index]?.id || choice.label !== choices[index]?.label))) closeRunMenu();
    choices = next;
    const selected = choices.find(choice => choice.id === (fixedRunId || selectedRunId)) ?? choices[0];
    selectedRunId = selected?.id;
    const multiple = choices.length > 1;
    choose.hidden = !multiple;
    label.hidden = multiple;
    actions.hidden = !selected;
    setText(label, selected?.label ?? '暂无文件改动记录');
    setText(choiceLabel, selected?.label);
    if (!selected) {
      generation++; clearTimeout(timer); state = { kind: 'closed' }; rendered = undefined;
      setText(notice, ''); setText(status, ''); body.replaceChildren();
      undo.disabled = true;
    }
  }

  async function refreshChanges() {
    clearTimeout(timer);
    const session = getSession(); const runId = selectedRunId;
    if (!session || !runId || !isVisible()) return;
    const own = ++generation; const sessionId = session.id;
    undo.disabled = true;
    if (state.kind !== 'undoing') state = { kind: 'loading', runId };
    try {
      const result = await request(wire.changes, `/api/runs/${runId}/changes`);
      if (own !== generation || getSession()?.id !== sessionId || selectedRunId !== runId || !isVisible()) return;
      state = { kind: 'ready', runId };
      setText(notice, result.notice);
      setText(status, result.undo ? ({ complete: '本轮文件工具改动已恢复。', conflict: '存在冲突，未覆盖文件。', partial: '仅恢复部分文件，请检查未恢复项。' })[result.undo.outcome] : '');
      const signature = JSON.stringify([runId, result.files, result.undo]);
      if (signature !== rendered) {
        rendered = signature; body.replaceChildren();
        for (const file of result.files) {
          const section = element('section', 'change-entry');
          const heading = element('div', 'change-heading');
          heading.append(fileButton(file.path, undefined, 'change-path'), element('span', 'row-diffAdded', `+${file.added}`), element('span', 'row-diffRemoved', `−${file.removed}`));
          section.append(heading);
          if (file.eligibility === 'externally_modified') section.append(element('div', 'change-warning', '含外部修改，无法自动 Undo；此 diff 是包含中间外部变化的合并结果。'));
          if (file.confirmation === 'unknown') section.append(element('div', 'change-warning', '文件工具结果尚未确认，不能自动 Undo；首次备份保留。'));
          else section.append(renderDiffCard(file, { maxLines: 80 }));
          body.append(section);
        }
        for (const problem of [...(result.undo?.conflicts ?? []), ...(result.undo?.failed ?? [])]) body.append(element('div', 'change-warning', `${problem.path}: ${problem.reason}`));
        if (!result.files.length) body.append(element('p', 'detail-metadata', '本轮没有文件工具改动。'));
      }
      undo.disabled = result.project_busy || !result.files.length || result.undo?.outcome === 'complete';
      onContentReady();
      if (result.project_busy) timer = setTimeout(() => { void refreshChanges(); }, 600);
    } catch (error) {
      if (own !== generation) return;
      state = { kind: 'failed', runId };
      setText(status, `读取改动失败，保留上次显示的 diff：${errorMessage(error)}`);
      undo.disabled = true;
    }
  }

  async function undoRun() {
    if (state.kind !== 'ready' || undo.disabled) return;
    const runId = state.runId; const sessionId = getSession()?.id;
    const own = ++generation; clearTimeout(timer);
    state = { kind: 'undoing', runId }; undo.disabled = true; setText(status, '正在恢复本轮文件工具改动…');
    try {
      await request(wire.undoReport, `/api/runs/${runId}/undo`, { method: 'POST' });
      if (own !== generation || getSession()?.id !== sessionId || !isVisible()) return;
      await refreshChanges();
    } catch (error) {
      if (own !== generation || getSession()?.id !== sessionId || !isVisible()) return;
      // Query existing state after an unknown response; never automatically repeat a side effect.
      await refreshChanges();
      notify(`Undo 响应未确认或未能开始，已重新查询本轮状态：${errorMessage(error)}`);
    }
  }

  refresh.addEventListener('click', () => { void refreshChanges(); });
  choose.addEventListener('click', () => {
    if (choose.ariaExpanded === 'true') return closeRunMenu();
    if (choices.length < 2) return;
    menu(choose, choices.map(({ id, label }) => ({ label, checked: id === selectedRunId, run: () => {
      if (id === selectedRunId) return;
      if (!fixedRunId) { selectedRunId = id; refreshChoices(); }
      onSelectRun(id);
      if (!fixedRunId) void refreshChanges();
    } })), { className: 'changes-run-menu', toggleAnchor: true });
  });
  undo.addEventListener('click', () => { void undoRun(); });

  return {
    /** @param {Session} snapshot */
    update(snapshot) {
    if (lastSessionId !== snapshot.id) {
      lastSessionId = snapshot.id; generation++; clearTimeout(timer); lastSignature = undefined;
      closeRunMenu(); state = { kind: 'closed' }; selectedRunId = undefined; body.replaceChildren(); rendered = undefined;
    }
    const signature = JSON.stringify(snapshot.runs.map(run => ({ id: run.id, state: run.state.kind, files: run.files, undo: run.undo })));
    if (signature !== lastSignature) { lastSignature = signature; refreshChoices(); if (isVisible() && state.kind !== 'undoing') void refreshChanges(); }
  }, dispose() { closeRunMenu(); generation++; clearTimeout(timer); },
  /** @param {boolean} shown */
  visible(shown) {
    if (shown) { panel.hidden = false; refreshChoices(); void refreshChanges(); }
    else { closeRunMenu(); generation++; clearTimeout(timer); state = { kind: 'closed' }; }
  } };
}
