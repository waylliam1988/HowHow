/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').SessionSummary} SessionSummary */
import { array, errorMessage, storedValue, string } from './validation.js';
import { createGitEnvironment } from './git-view.js';
import * as wire from './contracts.js';
import { element, displayPath, icon, requiredElement } from './dom.js';
import { request } from './api.js';
import { formDialog } from './dialogs.js';
import { uiStorage } from './ui-state.js';
import { menu, iconButton } from './popups.js';
import { tip } from './popups.js';
import { createRequestTrajectory } from './trajectory.js';
import { systemFileActions } from './file-browser.js';

/** @param {SessionSummary['status']} status */
const statusLabel=status=>status?.kind==='finished'?({completed:'已完成',cancelled:'已停止',interrupted:'已中断',failed:'失败'})[status.outcome]??'已结束':({idle:'未开始',running:'运行中',awaiting_approval:'等待审批'})[status.kind]??'未开始';

/** @param {{onSession:(session:Session)=>void,openSession:(id:string)=>unknown,notify:(message:string)=>void,openGit:()=>void,openTool:(id:string)=>void,draftChangeRequest:()=>void}} options */
export function createSessionViews({onSession,openSession,notify,openTool,openGit,draftChangeRequest}) {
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
  const planDock=element('details','howhow-plan-dock');const planTitle=element('summary');const planBody=element('div');
  planDock.hidden = true;
  planDock.append(planTitle,planBody);requiredElement('#composer').prepend(planDock);
  /** @type {string} */
  let planStamp;
  /** @param {Session | null} data */
  function updatePlan(data){const steps=data?.experience?.plan??[];planDock.hidden=!steps.length;const stamp=JSON.stringify([data?.id,steps]);if(stamp===planStamp)return;planStamp=stamp;planTitle.textContent=`计划 · ${steps.filter(row=>row.state==='done').length}/${steps.length}`;planBody.replaceChildren();for(const step of steps)planBody.append(element('div','howhow-plan-row',`${({done:'✓',running:'●',cancelled:'–',pending:'○'})[step.state]} ${step.text}`));}
  /** @param {Session} session */
  function editPlan(session) {
    const steps = session.experience?.plan ?? [];
    formDialog('编辑计划', form => {
      const input = element('textarea');
      input.rows = 8;
      input.ariaLabel = '计划';
      input.value = steps.map(step => step.text).join('\n');
      form.append(input);
      return input;
    }, async input => {
      const plan = input.value.split('\n').filter(line => line.trim())
        .map(text => ({ text, state: steps.find(step => step.text === text)?.state ?? 'pending' }));
      onSession(await request(wire.session, `/api/sessions/${session.id}/plan`, { method: 'PUT', body: plan }));
    }, '保存');
  }
  /** @param {Session} session */
  function newTask(session) {
    formDialog('新建只读子任务', form => {
      const text = element('textarea');
      text.rows = 5;
      text.required = true;
      text.ariaLabel = '任务说明';
      form.append(text);
      return text;
    }, async text => {
      const child = await request(wire.session, `/api/sessions/${session.id}/tasks`, {
        method: 'POST', body: { prompt: text.value, title: text.value.slice(0, 40) },
      });
      void openSession(child.id);
    }, '开始');
  }
  return {
    editPlan,
    newTask,
    /** @param {Session | null} data */
    update(data) {
      updatePlan(data);
      if (snapshot?.id !== data?.id) chatView.button.click();
      snapshot = data;
      requests.update(data);
      tabs.hidden = !data?.messages.length;
    },
    /** @param {Session} initial */
    info(initial){let data=initial;
  /** @type {string | undefined} */
  let stamp;const root=element('div','howhow-session-info');root.dataset.sessionId=initial.id;
      const orderKey = 'howhow.session-panel.order';
      const order = ['plan', 'tasks'];
      const saved = storedValue(uiStorage.getItem(orderKey), array(string));
      if (saved) {
        const ids = [...new Set(saved.filter(id => order.includes(id)))];
        order.splice(0, order.length, ...new Set([...ids, ...order]));
      }
      function sortSections() {
        const sections = order.map(id => root.querySelector(`[data-info-section="${id}"]`)).filter(section => section instanceof HTMLElement);
        const sortable = sections.filter(section => !section.hidden).length > 1;
        for (const section of sections) {
          if (section.firstElementChild instanceof HTMLElement) section.firstElementChild.draggable = sortable && !section.hidden;
          root.append(section);
        }
      }
      /** @type {string | undefined} */
      /** @type {string | undefined} */ let dragged;
      function clearDrop() {
        for (const target of root.querySelectorAll('[data-info-drop]')) target.removeAttribute('data-info-drop');
      }
      function clearDrag() {
        root.querySelector('[data-info-dragging]')?.removeAttribute('data-info-dragging');
        dragged = undefined;
        clearDrop();
      }
      root.addEventListener('dragstart', event => {
        const heading = (event.target instanceof Element ? event.target : null)?.closest('.howhow-info-heading[draggable="true"]');
        if (!heading) return;
        if ((event.target instanceof Element ? event.target : null)?.closest('button, input, a')) { event.preventDefault(); return; }
        const section = heading?.parentElement;
        if (!(section instanceof HTMLElement)) return;
        if (!event.dataTransfer) return;
        dragged = section.dataset.infoSection;
        section.dataset.infoDragging = '';
        event.dataTransfer.setData('text/plain', heading.textContent);
        event.dataTransfer.effectAllowed = 'move';
      });
      root.addEventListener('dragover', event => {
        if (!dragged) return;
        clearDrop();
        const target = (event.target instanceof Element ? event.target : null)?.closest('[data-info-section]');
        if (!(target instanceof HTMLElement) || target.dataset.infoSection === dragged) return;
        event.preventDefault();
        const rect = target.getBoundingClientRect();
        target.dataset.infoDrop = event.clientY < rect.top + rect.height / 2 ? 'before' : 'after';
      });
      root.addEventListener('drop', event => {
        const target = (event.target instanceof Element ? event.target : null)?.closest('[data-info-drop]');
        if (!(target instanceof HTMLElement) || !target.dataset.infoSection) return;
        if (!dragged || !target) return;
        event.preventDefault();
        order.splice(order.indexOf(dragged), 1);
        order.splice(order.indexOf(target.dataset.infoSection) + Number(target.dataset.infoDrop === 'after'), 0, dragged);
        uiStorage.setItem(orderKey, JSON.stringify(order));
        clearDrag();
        sortSections();
      });
      root.addEventListener('dragend', clearDrag);
      /**
       * @param {string | null | undefined} id
       * @param {string | number | null | undefined} title
       */
      /** @param {string | null} id @param {string} title */
      function infoSection(id, title) {
        const section = element('section');
        if (id) section.dataset.infoSection = id;
        const heading = element('div', 'howhow-info-heading');
        const label = element('h3', '', title);
        label.id = `howhow-session-info-${crypto.randomUUID()}`;
        section.setAttribute('aria-labelledby', label.id);
        heading.append(label);
        if (id) {
          const grip = element('span', 'howhow-info-grip');
          grip.ariaHidden = 'true';
          grip.append(icon('drag-handle-outline', 14));
          heading.append(grip);
        }
        section.append(heading);
        return section;
      }
      const git = createGitEnvironment(initial, openGit, draftChangeRequest);
      /** @param {Session} next */
      function update(next){data=next;const nextStamp=JSON.stringify([data.experience,data.model_selection,data.project,data.runs.at(-1)?.state]);if(stamp===nextStamp)return;stamp=nextStamp;
        const env = infoSection(null, '环境');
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
        const plan=infoSection('plan','计划');const steps=data?.experience?.plan??[];
        for(let index=0;index<steps.length;index++){const step=steps[index];if(!step)continue;const label=element('label','howhow-plan-row');const box=element('input');box.type='checkbox';box.checked=step.state==='done';box.addEventListener('change',async()=>{try{const changed=steps.map((step, slot) => slot === index ? {...step, state:box.checked ? 'done' : 'pending'} : step);onSession(await request(wire.session, `/api/sessions/${data.id}/plan`,{method:'PUT',body:changed}));}catch(error){notify(errorMessage(error));box.checked=!box.checked;}});label.append(box,element('span','',step.text));plan.append(label);}
        if (steps.length) {
          const edit = element('button', 'button-button button-outline button-sm', '编辑计划');
          edit.type = 'button';
          edit.addEventListener('click', () => editPlan(data));
          plan.append(edit);
          root.append(plan);
        }
        sortSections();
        const tasks = infoSection('tasks', '子任务');
        void request(wire.tasks, `/api/sessions/${data.id}/tasks`).then(result => {
          if (env.parentElement !== root || !result.tasks.length) return;
          for (const task of result.tasks) {
            const button = element('button', 'howhow-task-link', `${task.title} · ${statusLabel(task.status)}`);
            button.type = 'button';
            button.addEventListener('click', () => openSession(task.id));
            tasks.append(button);
          }
          root.append(tasks);
          sortSections();
        }).catch(/** @param {unknown} error */ (error) => {
          if (env.parentElement !== root) return;
          tasks.append(element('p', 'dialog-error', errorMessage(error)));
          root.append(tasks);
          sortSections();
        });
      }
      return {root,update,visible:git.visible,dispose:git.dispose,refresh:()=>{stamp=undefined;update(data);git.refresh();}};
    },
  };
}
