import * as wire from './contracts.js';
import { httpCode, request } from './api.js';
import { errorMessage, storedValue, string } from './validation.js';
import { element, icon, setText } from './dom.js';
import { dismissPopup, iconButton, menu, normalizeSearch, tip } from './popups.js';
import { renderDiffCard } from './changes.js';
import { formDialog } from './dialogs.js';
import { uiStorage } from './ui-state.js';

const scopeLabels = { branch: '分支', uncommitted: '未提交', unstaged: '未暂存', staged: '已暂存' };
const scopeNotes = {
  branch: '包含未提交的修改', uncommitted: '与 HEAD 比较，包含未跟踪的文件',
  unstaged: '与暂存区比较，包含未跟踪的文件', staged: '暂存区与 HEAD 的比较',
};
const kindLabels = { untracked: '未跟踪', added: '新文件', deleted: '已删除', renamed: '重命名', binary: '二进制或超出预览上限', modified: '' };
const labels = { branch: '比较范围', base: '基准分支' };
const layerLabels = { all:'全部文件', interface:'接口', implementation:'实现', test:'测试' };
/** @type {(keyof typeof layerLabels)[]} */ const layerOrder = ['all','interface','implementation','test'];
/** @param {GitFile} left @param {GitFile} right */
function comparePaths(left,right) {
  const a = left.path.split('/');
  const b = right.path.split('/');
  for (let i = 0; i < Math.min(a.length,b.length); i++) {
    const first = a[i] ?? '';
    const second = b[i] ?? '';
    if ((i === a.length-1) !== (i === b.length-1)) return i === a.length-1 ? 1 : -1;
    if (first !== second) return first < second ? -1 : 1;
  }
  return 0;
}
/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('./validation.js').Checked<typeof wire.gitSummary>} GitSummary */
/** @typedef {import('./validation.js').Checked<typeof wire.gitDiff>['files'][number]} GitFile */
/** @typedef {import('./validation.js').Checked<typeof wire.gitCommits>['commits']} GitCommits */
/** @typedef {keyof typeof scopeLabels} Scope */
/** @param {string} id */
const gitPath = id => '/api/sessions/' + id + '/git';

/** @param {Session} initial @param {() => void} open @param {() => void} draftChangeRequest */
export function createGitEnvironment(initial, open, draftChangeRequest) {
  const root = element('div', 'git-environment');
  let shown = false;
  let checkedAt = -Infinity;
  /** @type {AbortController | undefined} */ let pending;
  /** @type {Session} */ let current = initial;
  let runKey = '';
  async function refresh() {
    if (!shown || pending || performance.now() - checkedAt < 10_000) return;
    checkedAt = performance.now();
    const controller = new AbortController();
    pending = controller;
    try {
      const status = await request(wire.gitSummary, gitPath(current.id), { signal: controller.signal });
      if (pending !== controller) return;
      root.replaceChildren();
      if (status.kind === 'none') return;
      const checkout = element('div', 'howhow-info-directory git-checkout');
      checkout.append(icon('branch-outline', 16));
      if (status.kind === 'unavailable') {
        const unavailable = element('span', 'howhow-info-folder', '无法读取 Git');
        tip(unavailable, status.message);
        checkout.append(unavailable);
      } else {
        const branch = status.branch ?? (status.head ? '不在分支上 · ' + status.head.slice(0, 7) : '尚无提交');
        const branchText = element('span', 'howhow-info-folder git-checkout-name', branch);
        branchText.tabIndex = 0;
        tip(branchText, branch, '', 'top');
        checkout.append(branchText);
        const counts = status.counts;
        if (counts?.files) {
          const row = element('div', 'git-local-row');
          const summary = `本地变更 · ${counts.files} 个文件`;
          const view = element('button', 'git-local-view');
          view.type = 'button';
          view.ariaLabel = `${summary}，新增 ${counts.added} 行，删除 ${counts.removed} 行`;
          view.append(icon('file-diff-outline', 16), element('span', 'git-local-label', summary),
            element('span', 'git-local-added', '+' + counts.added),
            element('span', 'git-local-removed', '−' + counts.removed));
          view.addEventListener('click', open);
          const more = iconButton('ellipsis-outline', '本地变更操作', 'card-action git-local-menu');
          more.ariaHasPopup = 'menu';
          more.ariaExpanded = 'false';
          const canDraft = !!status.branch && status.default_base?.startsWith('refs/remotes/')
            && status.default_base.split('/').slice(3).join('/') !== status.branch;
          more.addEventListener('click', () => menu(more, [
            { label: '查看变更', run: open },
            ...(canDraft ? [{ label: '起草变更请求', run: draftChangeRequest }] : []),
          ], { align: 'end' }));
          row.append(view, more);
          root.append(checkout, row);
          return;
        }
      }
      root.append(checkout);
    } catch {
      if (!controller.signal.aborted) root.replaceChildren();
    } finally {
      if (pending === controller) pending = undefined;
    }
  }
  const focus = () => void refresh();
  return {
    root,
    /** @param {Session} snapshot */
    update(snapshot) {
      current = snapshot;
      const run = snapshot.runs.at(-1);
      const key = JSON.stringify([run?.id, run?.state.kind, run?.files]);
      if (runKey === key) return;
      runKey = key;
      void refresh();
    },
    /** @param {boolean} visible */
    visible(visible) {
      if (shown === visible) return;
      shown = visible;
      if (shown) {
        checkedAt = -Infinity;
        window.addEventListener('focus', focus);
        void refresh();
      } else {
        window.removeEventListener('focus', focus);
        pending?.abort();
        pending = undefined;
      }
    },
    refresh: focus,
    dispose() { this.visible(false); },
  };
}

/** @param {Session} initial @param {{openFile:(path:string)=>void,quote:(text:string)=>void,ready:()=>void}} options */
export function createGitDocument(initial, { openFile, quote, ready }) {
  const root = element('div', 'git-changes');
  const header = element('div', 'git-header');
  const toolbar = element('div', 'git-toolbar');
  const branch = element('span', 'git-branch');
  const scopeButton = element('button', 'button-button button-outline button-sm');
  const baseButton = element('button', 'button-button button-ghost button-sm');
  const commitButton = element('button', 'button-button button-ghost button-sm');
  commitButton.ariaLabel = '选择提交';
  for (const node of [scopeButton, baseButton, commitButton]) node.type = 'button';
  scopeButton.ariaLabel = labels.branch;
  baseButton.ariaLabel = labels.base;
  const note = element('span', 'git-note');
  const files = iconButton('folder-open', '跳到文件', 'card-action');
  const treeButton = iconButton('dock-split', '文件树', 'card-action');
  const layers = iconButton('layers-outline', '分层', 'card-action');
  const tests = iconButton('eye-outline', '隐藏测试文件', 'card-action git-test-option');
  const progress = element('span','git-review-progress');
  progress.role = 'status';
  const expand = iconButton('chevron-down-outline', '全部展开', 'card-action');
  const split = iconButton('dock-split', '并排比较', 'card-action');
  const wrap = iconButton('wrap-lines-outline', '自动换行', 'card-action');
  const refreshButton = iconButton('refresh-outline', '刷新', 'card-action');
  const viewOptions = iconButton('ellipsis-outline', '更多视图选项', 'card-action git-view-options');
  const totals = element('span', 'git-totals');
  const notice = element('div', 'git-notice');
  notice.role = 'status';
  const contents = element('div', 'git-files');
  contents.tabIndex = 0;
  const body = element('div','git-review-body');
  const tree = element('aside','git-tree');
  tree.hidden = true;
  const treeFilter = element('input','field-input');
  treeFilter.type = 'search';
  treeFilter.placeholder = treeFilter.ariaLabel = '搜索改动文件';
  const layerBar = element('div','git-layer-bar');
  const treeList = element('div','git-tree-list');
  tree.append(treeFilter,layerBar,treeList);
  body.append(tree,contents);
  header.append(branch, baseButton, commitButton, note, scopeButton);
  for (const item of [totals, expand, split, wrap]) item.classList.add('git-inline-option');
  toolbar.append(treeButton, files, layers, tests, totals, expand, split, wrap, progress, viewOptions, refreshButton);
  root.append(header, toolbar, notice, body);
  /** @type {Scope} */ let scope = 'branch';
  /** @type {string | undefined} */ let base;
  /** @type {{first:string,last:string} | undefined} */ let range;
  /** @type {string | undefined} */ let commitAnchor;
  /** @type {AbortController | undefined} */ let commitLoad;
  /** @type {{key:string,commits:GitCommits} | undefined} */ let commitHistory;
  let loadedSource = '';
  /** @type {GitFile[]} */ let comparisonFiles = [];
  /** @type {keyof typeof layerLabels} */ let layer = 'all';
  let hideTests = false;
  /** @type {Map<string,boolean>} */ const treeFolders = new Map([]);
  /** @type {GitSummary | undefined} */ let status;
  /** @type {AbortController | undefined} */ let pending;
  /** @type {Map<string, {file:GitFile, element:HTMLDetailsElement}>} */ const cards = new Map([]);
  let shown = false;
  let initialized = false;
  let sideBySide = true;
  let wrapped = true;
  let runKey = '';
  /** @type {Map<string, ReturnType<typeof renderDiffCard>>} */ const rendered = new Map([]);

  function updateHeader() {
    branch.textContent = status?.kind === 'ready'
      ? status.branch ?? status.head?.slice(0, 7) ?? '尚无提交' : '';
    if (branch.textContent) tip(branch, branch.textContent);
    baseButton.hidden = scope !== 'branch';
    baseButton.textContent = base?.replace(/^refs\/(heads|remotes)\//, '') ?? '默认';
    commitButton.hidden = scope !== 'branch';
    commitButton.textContent = range ? (range.first === range.last ? range.first.slice(0,7)
      : `${range.first.slice(0,7)}…${range.last.slice(0,7)}`) : '全部提交';
    note.textContent = scope === 'branch' && range ? '' : scopeNotes[scope];
    scopeButton.textContent = scopeLabels[scope] + ' ▾';
  }

  function comparisonQuery() {
    const query = new URLSearchParams({ scope });
    if (scope === 'branch' && base) query.set('base',base);
    if (scope === 'branch' && range) {
      query.set('first',range.first);
      query.set('last',range.last);
    }
    return query;
  }

  /** @param {string} path */
  const reviewKey = path => `howhow.diff.review.${JSON.stringify([initial.id,scope,base,range?.first,range?.last,path])}`;
  /** @param {GitFile} file */
  const reviewed = file => storedValue(uiStorage.getItem(reviewKey(file.path)),string);
  const displayedFiles = () => comparisonFiles.filter(file => (!hideTests || file.layer !== 'test')
    && (layer === 'all' || layer === file.layer));

  function updateReview() {
    const list = displayedFiles();
    const count = list.filter(file => reviewed(file) === file.version).length;
    progress.style.setProperty('--reviewed',String(list.length ? count/list.length : 0));
    progress.replaceChildren(element('span','git-review-ring'),element('span','git-progress-label','已审阅'),
      element('span','',`${count} / ${list.length}`));
    tip(progress,`已审阅 ${count} / ${list.length}`);
  }

  /** @param {string} path */
  function jump(path) {
    const card = cards.get(path)?.element;
    if (!card) return;
    card.open = true;
    card.querySelector('summary')?.focus({ preventScroll:true });
    card.scrollIntoView({ block:'start', inline:'nearest' });
  }

  /** @param {keyof typeof layerLabels} value */
  function setLayer(value) { layer = value; paint(); }

  function layerItems() {
    return layerOrder.map(value => ({
      label:layerLabels[value], count:comparisonFiles.filter(file => value === 'all'
        ? !hideTests || file.layer !== 'test' : file.layer === value).length,
      checked:layer === value, disabled:hideTests && value === 'test', run:() => setLayer(value),
    }));
  }

  function drawTree() {
    if (tree.hidden) return;
    layerBar.replaceChildren(...layerItems().map(item => {
      const button = element('button','button-button button-ghost button-sm',`${item.label} ${item.count}`);
      button.type = 'button';
      button.ariaPressed = String(item.checked);
      button.disabled = item.disabled;
      button.addEventListener('click',item.run);
      return button;
    }));
    const terms = normalizeSearch(treeFilter.value).split(/\s+/).filter(Boolean);
    const list = displayedFiles().filter(file => terms.every(term => normalizeSearch(file.path).includes(term)));
    /** @param {GitFile[]} entries @param {string} prefix @returns {HTMLElement[]} */
    function children(entries,prefix) {
      /** @type {Map<string,GitFile[]>} */ const folders = new Map([]);
      /** @type {GitFile[]} */ const leaves = [];
      for (const file of entries) {
        const name = file.path.slice(prefix.length);
        const parent = name.indexOf('/');
        if (parent === -1) { leaves.push(file); continue; }
        const folder = name.slice(0,parent);
        const group = folders.get(folder) ?? [];
        group.push(file);
        folders.set(folder,group);
      }
      const directories = [...folders.keys()].sort().map(name => {
        const path = prefix+name+'/';
        const group = folders.get(name) ?? [];
        const folder = element('details','git-tree-folder');
        folder.open = !!terms.length || (treeFolders.get(path) ?? true);
        const heading = element('summary','git-tree-label',name);
        heading.classList.toggle('git-reviewed',group.every(file => reviewed(file) === file.version));
        folder.append(heading,...children(group,path));
        heading.addEventListener('click',() => { if (!terms.length) treeFolders.set(path,!folder.open); });
        return folder;
      });
      return [...directories,...leaves.map(file => {
        const button = element('button','git-tree-label',file.path.slice(prefix.length));
        button.type = 'button';
        const version = reviewed(file);
        button.classList.toggle('git-reviewed',version === file.version);
        if (version) button.ariaDescription = version === file.version ? '已审阅' : '有新改动';
        tip(button,file.path);
        button.addEventListener('click',() => jump(file.path));
        return button;
      })];
    }
    const scroll = treeList.scrollTop;
    treeList.replaceChildren(...children(list,''));
    treeList.scrollTop = scroll;
  }

  /** @param {GitFile} file @param {HTMLDetailsElement} card */
  function toggleReviewed(file,card) {
    if (reviewed(file) === file.version) {
      uiStorage.removeItem(reviewKey(file.path));
      card.open = true;
    } else {
      uiStorage.setItem(reviewKey(file.path),JSON.stringify(file.version));
      card.open = false;
    }
    paintReviewMark(file,card);
    updateReview();
    drawTree();
  }

  /** @param {GitFile} file @param {HTMLDetailsElement} card */
  function paintReviewMark(file,card) {
    const previous = reviewed(file);
    const mark = card.querySelector('.git-review-mark');
    if (mark) mark.setAttribute('aria-pressed',String(previous === file.version));
    const changed = card.querySelector('.git-review-changed');
    if (changed instanceof HTMLElement) changed.hidden = !previous || previous === file.version;
    card.classList.toggle('git-reviewed',previous === file.version);
  }

  function paint() {
    const list = displayedFiles();
    const query = comparisonQuery();
    const source = query.toString();
    const changed = new Set(list.map(file => file.path));
    for (const [path, card] of cards) {
      if (changed.has(path)) continue;
      card.element.remove();
      cards.delete(path);
      rendered.delete(path);
    }
    let drawCount = 0;
    for (const [index, file] of list.entries()) {
      const old = cards.get(file.path);
      drawCount += file.added + file.removed;
      if (old && old.element.dataset.gitSource === source && JSON.stringify(old.file) === JSON.stringify(file)) {
        paintReviewMark(file,old.element);
        if (old.element !== contents.children[index]) contents.insertBefore(old.element, contents.children[index] ?? null);
        continue;
      }
      const name = file.path.split('/').at(-1) ?? file.path;
      const path = file.path.slice(0, Math.max(0, file.path.length - name.length - 1));
      const card = element('details', 'git-file');
      card.dataset.gitSource = source;
      const heading = element('summary', 'git-file-header');
      const title = element('span', 'git-file-name', name);
      tip(title, file.old_path ? file.old_path + '\n' + file.path : file.path);
      const counts = element('span', 'git-file-counts');
      counts.append(element('span', 'row-diffAdded', '+' + file.added), element('span', 'row-diffRemoved', '−' + file.removed));
      const more = iconButton('ellipsis-outline', '文件操作', 'card-action');
      const mark = iconButton('check-outline','已审阅','card-action git-review-mark');
      mark.addEventListener('click',event => {
        event.preventDefault();
        toggleReviewed(file,card);
      });
      more.addEventListener('click', event => {
        event.preventDefault();
        const prefix = status?.kind === 'ready' ? status.project_prefix : '';
        const projectPath = file.path.startsWith(prefix) ? file.path.slice(prefix.length) : '';
        menu(more, [
          { label: '复制路径', run: () => navigator.clipboard.writeText(file.path) },
          ...(file.patch ? [{ label: '复制变更', run: () => navigator.clipboard.writeText(file.patch) }] : []),
          ...(file.kind === 'deleted' || !projectPath ? [] : [{ label: '打开文件', run: () => openFile(projectPath) }]),
        ], { align: 'end' });
      });
      heading.append(title, element('span', 'git-file-directory', path),
        element('span', 'git-file-kind', kindLabels[file.kind]), element('span','git-review-changed','有新改动'), counts, mark, more);
      card.append(heading);
      const previous = reviewed(file);
      card.open = previous ? previous !== file.version : old?.element.open ?? (drawCount <= 5000 && file.added + file.removed <= 1000);
      paintReviewMark(file,card);
      rendered.delete(file.path);
      if (old) old.element.remove();
      function draw() {
        if (!card.open || card.childElementCount > 1) return;
        if (!file.patch || file.kind === 'binary') {
          card.append(element('p', 'git-notice', file.kind === 'binary' ? '二进制文件或文件超出预览上限。' : '文件内容没有变更。'));
          return;
        }
        const loadContext = ['untracked','added','deleted','binary'].includes(file.kind) ? undefined
          : async (/** @type {number} */ line, /** @type {number} */ limit) => {
            const params = new URLSearchParams(query);
            params.set('path',file.path);
            params.set('version',file.version);
            params.set('line',String(line));
            params.set('limit',String(limit));
            const result = await request(wire.gitContext,gitPath(initial.id)+'/context?'+params);
            return result.lines;
          };
        const content = renderDiffCard({ path:file.path,diff:file.patch,after_version:file.version }, {
          maxLines: 1000, sideBySide, wrapLines: wrapped, ...(loadContext && {loadContext}),
          onLine: (anchor, { side, number, text }) => {
            const path = side === 'old' ? file.old_path ?? file.path : file.path;
            const location = `${path}:${number}（${side === 'old' ? '修改前' : '修改后'}）`;
            menu(anchor, [{ label: '添加评论', run: () => {
              let comment = '';
              const dialog = formDialog('添加评论', form => {
                const input = element('textarea');
                input.ariaLabel = '评论';
                input.placeholder = '写下你想讨论的问题';
                input.required = true;
                input.rows = 4;
                form.append(element('p', 'git-comment-location', location),
                  element('pre', 'git-comment-source', text), input);
                return input;
              }, input => {
                comment = input.value.trim();
                if (!comment) throw new Error('请输入评论。');
              }, '加入聊天输入框');
              dialog.addEventListener('close', () => {
                if (comment) quote(`${location}\n${text}\n\n${comment}`);
              });
            } }]);
          },
        });
        rendered.set(file.path, content);
        card.append(content);
      }
      card.addEventListener('toggle', draw);
      cards.set(file.path, {file,element:card});
      contents.insertBefore(card, contents.children[index] ?? null);
      draw();
    }
    totals.replaceChildren(element('span', 'row-diffAdded', '+' + list.reduce((sum, file) => sum + file.added, 0)),
      element('span', 'row-diffRemoved', '−' + list.reduce((sum, file) => sum + file.removed, 0)));
    updateReview();
    drawTree();
  }

  async function refresh() {
    if (!shown) return;
    pending?.abort();
    const controller = new AbortController();
    pending = controller;
    refreshButton.ariaBusy = 'true';
    if (!cards.size) setText(notice, '正在读取变更…');
    try {
      status = await request(wire.gitSummary, gitPath(initial.id), { signal: controller.signal });
      if (pending !== controller) return;
      if (status.kind !== 'ready') {
        comparisonFiles = [];
        paint();
        setText(notice, status.kind === 'none' ? '当前工作目录不在 Git 仓库中。' : status.message);
        return;
      }
      if (!initialized && !status.default_base) scope = 'uncommitted';
      initialized = true;
      updateHeader();
      const query = comparisonQuery();
      if (loadedSource !== query.toString()) {
        comparisonFiles = [];
        paint();
        setText(notice,'正在读取变更…');
      }
      const comparison = await request(wire.gitDiff, gitPath(initial.id) + '/diff?' + query, { signal: controller.signal });
      if (pending !== controller) return;
      loadedSource = query.toString();
      comparisonFiles = comparison.files.sort(comparePaths);
      paint();
      setText(notice, comparison.omitted ? '另有 ' + comparison.omitted + ' 个文件超出显示上限。'
        : comparison.files.length ? '' : '此范围没有文件变更。');
    } catch (error) {
      if (!controller.signal.aborted) {
        if (scope === 'branch' && httpCode(error) === 'GitBaseMissing') {
          comparisonFiles = [];
          paint();
          const reset = element('button', 'button-button button-outline button-sm', base ? '使用默认基准分支' : '选择基准分支');
          reset.type = 'button';
          reset.addEventListener('click', () => {
            if (base) changeBase(undefined);
            else baseButton.click();
          });
          notice.replaceChildren(element('span', '', errorMessage(error)), reset);
        } else if (range && ['GitCommitsMissing','InvalidGitCommits'].includes(httpCode(error) ?? '')) {
          const reset = element('button','button-button button-outline button-sm','查看全部提交');
          reset.type = 'button';
          reset.addEventListener('click',() => { range = commitAnchor = undefined; updateHeader(); void refresh(); });
          notice.replaceChildren(element('span','',errorMessage(error)), reset);
        } else {
          const retry = element('button', 'button-button button-outline button-sm', '重试');
          retry.type = 'button';
          retry.addEventListener('click', () => void refresh());
          notice.replaceChildren(element('span', '', errorMessage(error)), retry);
        }
      }
    } finally {
      if (pending === controller) {
        pending = undefined;
        refreshButton.ariaBusy = 'false';
        ready();
      }
    }
  }
  scopeButton.addEventListener('click', () => menu(scopeButton, /** @type {const} */ (['branch', 'uncommitted', 'unstaged', 'staged']).map(value => ({
    label: scopeLabels[value], checked: scope === value,
    run: () => {
      if (scope === value) return;
      scope = value;
      range = commitAnchor = undefined;
      updateHeader();
      void refresh();
    },
  }))));
  /** @param {string | undefined} value */
  function changeBase(value) {
    if (value === base) return;
    base = value;
    range = commitAnchor = undefined;
    updateHeader();
    void refresh();
  }
  baseButton.addEventListener('click', () => {
    if (status?.kind !== 'ready') return;
    menu(baseButton, [{ label: '默认', checked: !base, run: () => changeBase(undefined) },
      ...status.branches.map(branch => ({label:branch.name, checked:base === branch.reference,
        searchText:branch.name, run: () => changeBase(branch.reference),
      }))], { search:'搜索分支' });
  });
  commitButton.addEventListener('click', () => {
    if (status?.kind !== 'ready') return;
    const key = JSON.stringify([status.head,status.branch,base ?? status.default_base]);
    if (commitHistory?.key === key) {
      showCommits(commitHistory.commits);
      return;
    }
    const controller = new AbortController();
    commitLoad = controller;
    const pendingMenu = menu(commitButton,[{ label:'正在读取提交…',disabled:true }],{ onClose:() => controller.abort() });
    const query = new URLSearchParams();
    if (base) query.set('base',base);
    void request(wire.gitCommits,gitPath(initial.id)+'/commits?'+query,{ signal:controller.signal }).then(({ commits }) => {
      if (!pendingMenu.isConnected || controller.signal.aborted) return;
      commitHistory = {key,commits};
      showCommits(commits);
    }).catch((/** @type {unknown} */ error) => {
      if (!pendingMenu.isConnected || controller.signal.aborted) return;
      menu(commitButton,[{ label:errorMessage(error),disabled:true },{ label:'重试',run:() => commitButton.click() }]);
    });
  });
  /** @param {GitCommits} commits */
  function showCommits(commits) {
    const first = range ? commits.findIndex(commit => commit.id === range?.first) : -1;
    const last = range ? commits.findIndex(commit => commit.id === range?.last) : -1;
    menu(commitButton,[{ label:'全部提交',checked:!range,run:() => {
        range = commitAnchor = undefined;
        updateHeader();
        void refresh();
      }},...commits.map((commit,index) => ({
        label:commit.subject || commit.id.slice(0,7), description:commit.id.slice(0,7),
        searchText:commit.subject+' '+commit.id,
        checked:first >= 0 && index >= first && index <= last,
        run: (/** @type {MouseEvent} */ event) => {
          const anchor = event.shiftKey ? commits.findIndex(item => item.id === commitAnchor) : -1;
          range = {first:commits[Math.min(index,anchor < 0 ? index : anchor)]?.id ?? commit.id,
            last:commits[Math.max(index,anchor)]?.id ?? commit.id};
          if (anchor < 0) commitAnchor = commit.id;
          updateHeader();
          void refresh();
          if (!event.shiftKey) commitButton.click();
        },
      }))],{ search:'搜索提交' });
  }
  files.addEventListener('click', () => menu(files, [...cards.values()].map(card => ({
    label: card.file.path, searchText:card.file.path, run: () => jump(card.file.path),
  })), { search: '搜索文件' }));
  treeButton.addEventListener('click',() => {
    tree.hidden = !tree.hidden;
    treeButton.ariaPressed = String(!tree.hidden);
    layers.hidden = !tree.hidden;
    drawTree();
  });
  treeFilter.addEventListener('input',drawTree);
  layers.addEventListener('click',() => menu(layers,layerItems().map(item => ({ ...item,label:`${item.label} · ${item.count}` }))));
  tests.addEventListener('click',() => {
    hideTests = !hideTests;
    tests.ariaPressed = String(hideTests);
    if (hideTests && layer === 'test') layer = 'all';
    paint();
  });
  contents.addEventListener('keydown',event => {
    if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey
      || event.isComposing || !(event.target instanceof HTMLElement) || event.target.closest('input,textarea,[contenteditable]')
      || !getSelection()?.isCollapsed) return;
    const list = [...cards.values()];
    const focused = event.target.closest('.git-file');
    const top = contents.getBoundingClientRect().top;
    const index = list.findIndex(card => focused ? card.element === focused : card.element.getBoundingClientRect().bottom > top);
    const current = list[index];
    if (!current) return;
    if (event.key.toLowerCase() === 'v') {
      event.preventDefault();
      toggleReviewed(current.file,current.element);
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      if (event.target.closest('button')) return;
      event.preventDefault();
      const next = list[index+(event.key === 'ArrowLeft' ? -1 : 1)];
      if (next) jump(next.file.path);
    }
  });
  expand.addEventListener('click', () => {
    const open = [...cards.values()].some(card => !card.element.open);
    for (const card of cards.values()) card.element.open = open;
    expand.ariaPressed = String(open);
    tip(expand, open ? '全部收起' : '全部展开');
  });
  function changeView() {
    split.ariaPressed = String(sideBySide);
    wrap.ariaPressed = String(wrapped);
    for (const view of rendered.values()) view.setDiffView(sideBySide, wrapped);
  }
  split.addEventListener('click', () => { sideBySide = !sideBySide; changeView(); });
  wrap.addEventListener('click', () => { wrapped = !wrapped; changeView(); });
  viewOptions.addEventListener('click', () => menu(viewOptions, [
    { label: totals.textContent ?? '', disabled: true },
    { label: [...cards.values()].some(card => !card.element.open) ? '全部展开' : '全部收起', run: () => expand.click() },
    { label: '并排比较', checked: sideBySide, run: () => split.click() },
    { label: '自动换行', checked: wrapped, run: () => wrap.click() },
    { label: '隐藏测试文件', checked:hideTests, run:() => tests.click() },
    { label: '刷新', run: () => refreshButton.click() },
  ]));
  refreshButton.addEventListener('click', () => { commitHistory = undefined; void refresh(); });
  const focus = () => void refresh();
  /** @param {StorageEvent} event */
  const updateStoredReviews = event => {
    if (!event.key?.startsWith('howhow.diff.review.')) return;
    for (const {file,element} of cards.values()) {
      if (event.key !== reviewKey(file.path)) continue;
      element.open = reviewed(file) !== file.version;
      paintReviewMark(file,element);
    }
    updateReview();
    drawTree();
  };
  updateHeader();
  changeView();
  return {
    root, scrollElement: contents, refresh,
    /** @param {Session} snapshot */
    update(snapshot) {
      const run = snapshot.runs.at(-1);
      const key = JSON.stringify([run?.id,run?.state.kind,run?.files]);
      if (key !== runKey && runKey && run?.state.kind === 'finished') void refresh();
      runKey = key;
    },
    /** @param {boolean} value */
    visible(value) {
      if (shown === value) return;
      shown = value;
      if (shown) {
        window.addEventListener('focus', focus);
        window.addEventListener('storage',updateStoredReviews);
        void refresh();
      } else {
        window.removeEventListener('focus', focus);
        window.removeEventListener('storage',updateStoredReviews);
        pending?.abort();
        pending = undefined;
        if (commitButton.ariaExpanded === 'true') dismissPopup();
        commitLoad?.abort();
      }
    },
    dispose() { this.visible(false); },
  };
}
