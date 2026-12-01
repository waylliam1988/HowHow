/** @typedef {import('../types/contracts.js').Session} Session */
import { createGitEnvironment } from './git-view.js';
import { element, displayPath, icon, requiredElement } from './dom.js';
import { menu, iconButton } from './popups.js';
import { tip } from './popups.js';
import { createRequestTrajectory } from './trajectory.js';
import { systemFileActions } from './file-browser.js';

/** @param {{notify:(message:string)=>void,openGit:()=>void,openTool:(id:string)=>void,draftChangeRequest:()=>void}} options */
export function createSessionViews({notify,openTool,openGit,draftChangeRequest}) {
  const tabs=element('div','conversation-tabs');const list=element('div','conversation-viewTabs');list.role='tablist';list.ariaLabel='会话视图';tabs.append(list);requiredElement('.conversation-header').append(tabs);
  const transcript=requiredElement('.chat-frame');const trajectory=element('div','howhow-trajectory');trajectory.hidden=true;requiredElement('#view-area').append(trajectory);let view='chat';
  /** @type {Session | null | undefined} */ let snapshot;
  const requests = createRequestTrajectory(openTool);
  trajectory.append(requests.root);
  /** @type {{id:string,button:HTMLButtonElement}[]} */ const chooser=[];
  for (const [id, label] of /** @type {const} */ ([['chat', '聊天'], ['trajectory', '轨迹']])) {
    const button = element('button', 'conversation-tab', label);
    button.type = 'button';
    button.role = 'tab';
    button.ariaSelected = String(id === view);
    button.addEventListener('click', () => {
      view = id;
      for (const item of chooser) {
        item.button.ariaSelected = String(item.id === view);
        item.button.classList.toggle('conversation-tabActive', item.id === view);
      }
      transcript.hidden = view !== 'chat';
      trajectory.hidden = view !== 'trajectory';
      requests.show(view === 'trajectory');
      updateMore();
    });
    list.append(button);
    chooser.push({ id, button });
  }
  const [chat, trace] = chooser;
  if (!chat || !trace) throw new Error('会话视图缺少导航按钮。');
  const chatView = chat;
  const traceView = trace;
  let pinned = true;
  const more = iconButton('ellipsis-outline', '更多会话视图', 'button-button button-ghost button-sm conversation-viewsMore');
  more.firstElementChild?.setAttribute('width', '13');
  more.firstElementChild?.setAttribute('height', '13');
  tabs.append(more);
  more.ariaHasPopup = 'menu';
  function updateMore() {
    traceView.button.hidden = !pinned || tabs.clientWidth < 288;
    more.classList.toggle('conversation-viewsMoreActive', view === 'trajectory' && traceView.button.hidden);
  }
  new ResizeObserver(updateMore).observe(tabs);
  traceView.button.addEventListener('contextmenu', event => {
    event.preventDefault();
    menu(traceView.button, [{
      label: '收起轨迹', run: () => { pinned = false; updateMore(); more.focus(); },
    }], { point: { x: event.clientX, y: event.clientY } });
  });
  more.addEventListener('click', () => {
    /** @type {import('./popups.js').MenuItem[]} */
    const items = traceView.button.hidden
      ? [{ label: '轨迹', checked: view === 'trajectory', run: () => traceView.button.click() }]
      : [];
    items.push({ label: pinned ? '收起轨迹' : '固定轨迹', run: () => { pinned = !pinned; updateMore(); } });
    menu(more, items, { className: 'conversation-viewsMoreMenu' });
  });
  chatView.button.classList.add('conversation-tabActive');
  return {
    /** @param {Session | null} data */
    update(data) {
      if (snapshot?.id !== data?.id) chatView.button.click();
      snapshot = data;
      requests.update(data);
      tabs.hidden = !data?.messages.length;
    },
    /** @param {Session} initial */
    info(initial){let data=initial;
  /** @type {string | undefined} */
  let stamp;const root=element('div','howhow-session-info');root.dataset.sessionId=initial.id;
      function environmentSection() {
        const section = element('section');
        const heading = element('div', 'howhow-info-heading');
        const label = element('h3', '', '环境');
        label.id = 'howhow-session-info-environment';
        section.setAttribute('aria-labelledby', label.id);
        heading.append(label);
        section.append(heading);
        return section;
      }
      const git = createGitEnvironment(initial, openGit, draftChangeRequest);
      /** @param {Session} next */
      function update(next){data=next;const nextStamp=JSON.stringify([data.experience,data.model_selection,data.project,data.runs.at(-1)?.state]);if(stamp===nextStamp)return;stamp=nextStamp;
        const env = environmentSection();
        const path = displayPath(data.project);
        const trimmed = path.replace(/[/\\]+$/, '') || path;
        const divider = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
        const parent = divider >= 0 ? trimmed.slice(0, divider > 2 ? divider : divider + 1) : '';
        const folder = element('span', 'howhow-info-folder');
        folder.tabIndex = 0;
        folder.append(element('span', 'howhow-info-folder-name', divider >= 0 ? trimmed.slice(divider + 1) || path : path));
        if (parent) folder.append(element('span', 'howhow-info-folder-parent', parent));
        tip(folder, `工作目录\n${path}`, '', 'top');
        const more = iconButton('ellipsis-outline', '工作目录操作', 'button-button button-ghost button-sm howhow-info-directory-menu');
        more.ariaHasPopup = 'menu';
        const directory = element('div', 'howhow-info-directory');
        directory.append(icon('folder-close', 16), folder, more);
        const showDirectoryMenu = /** @param {import('./popups.js').Point} [point] */ (point) => menu(more, [
          ...systemFileActions(data.id, '.', notify, true),
          { label: '复制工作目录', run: () => navigator.clipboard.writeText(path) },
        ], { point, align: 'end' });
        more.addEventListener('click', () => showDirectoryMenu());
        directory.addEventListener('contextmenu', event => {
          event.preventDefault();
          showDirectoryMenu({ x: event.clientX, y: event.clientY });
        });
        env.append(directory, git.root);
        git.update(data);
        root.replaceChildren(env);
      }
      return {root,update,visible:git.visible,dispose:git.dispose,refresh:()=>{stamp=undefined;update(data);git.refresh();}};
    },
  };
}
