/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {{getSession:()=>Session|null, getHistory:()=>ReturnType<typeof import('./history.js').createHistory>,
 * openSession:(id:string)=>Promise<void>, focusComposer:()=>void, openFile:(path:string)=>void,
 * notify:ReturnType<typeof import('./notices.js').createNotices>}} WorkspaceOptions */
import * as wire from './contracts.js';
import { request } from './api.js';
import { displayPath, requiredElement } from './dom.js';
import { menu } from './popups.js';
import { decorateDialog, showError } from './dialogs.js';
import { pick } from './picker.js';
import { errorMessage } from './validation.js';
import { projectSuffixes, rankWorkspace } from './workspace-search.js';

/** @param {WorkspaceOptions} options */
export function createWorkspaceActions({getSession, getHistory, openSession, focusComposer, openFile, notify}) {
  const projectDialog = requiredElement('#project-dialog', HTMLDialogElement);
  let projectIntent = 'conversation';
  function chooseProject() {
    requiredElement('#project-form h2').textContent = projectIntent === 'workspace' ? '添加工作区' : '打开项目';
    requiredElement('#project-form button[type="submit"]', HTMLButtonElement).textContent = projectIntent === 'workspace' ? '添加' : '打开';
    const field = requiredElement('#project-form input', HTMLInputElement);
    const current = getSession();
    field.value = current?.project ? displayPath(current.project) : localStorage.getItem('howhow.project') ?? '';
    requiredElement('#project-form .dialog-error').textContent='';
    projectDialog.showModal(); field.focus();
  }
  requiredElement('#project', HTMLButtonElement).addEventListener('click', () => { projectIntent = 'conversation'; chooseProject(); });
  requiredElement('#hero-project', HTMLButtonElement).addEventListener('click', event => {
    const history = getHistory();
    const current = getSession();
    const projects = history.projects();
    const titles = projects.map(project => history.projectTitle(project));
    const suffixes = projectSuffixes(projects, titles);
    const items = projects.map((project, index) => {
      const label = titles[index] ?? project;
      return { label, icon: 'folder-close', checked: current?.project === project,
        searchKeys: { title: label, path: displayPath(project) },
        ...(suffixes[index] ? {description: suffixes[index], tooltip: displayPath(project)} : {}),
        run: () => newChat(project) };
    });
    if (!(event.currentTarget instanceof HTMLElement)) return;
    menu(event.currentTarget, [
      ...items,
      ...(items.length ? [{ separator: true }] : []),
      { label: '添加工作区…', icon: 'project-add-outline', run: addWorkspace },
      { label: '输入目录路径…', icon: 'folder-open', run: () => { projectIntent = 'workspace'; chooseProject(); } },
    ], { className: 'workspace-picker', ...(items.length > 1 ? {search:'搜索工作区'} : {}), searchRank: (keys, words) => keys ? rankWorkspace(keys, words) : Infinity });
  });
  async function newChat(project = getSession()?.project) {
    if (!project) { projectIntent = 'conversation'; chooseProject(); return; }
    try {
      const session = await request(wire.sessionIdentity, '/api/sessions', { method: 'POST', body: { project, register_project:false } });
      await openSession(session.id); await getHistory().revealActive(session.project,true); focusComposer();
    } catch (error) { notify(errorMessage(error)); }
  }
  requiredElement('#new-chat', HTMLButtonElement).addEventListener('click', () => { void newChat(); });
  requiredElement('#header-new-chat', HTMLButtonElement).addEventListener('click', () => { void newChat(); });
  requiredElement('#project-form', HTMLFormElement).addEventListener('submit', async event => {
    event.preventDefault(); const form = event.currentTarget;
    if (!(form instanceof HTMLFormElement)) return;
    const project = new FormData(form).get('project');
    if (typeof project !== 'string') return;
    const submit = requiredElement('button[type="submit"]', HTMLButtonElement, form); submit.disabled = true;
    try {
      if (projectIntent === 'workspace') {
        await request(wire.navigation, '/api/navigation', { method: 'POST', body: { action: 'add_project', project } });
      }
      const session = await request(wire.sessionIdentity, '/api/sessions', { method: 'POST', body: { project } });
      localStorage.setItem('howhow.project', project); projectDialog.close(); await openSession(session.id); await getHistory().revealActive(session.project,true); focusComposer();
    } catch (error) { showError(requiredElement('.dialog-error', HTMLElement, form), error); }
    finally { submit.disabled = false; }
  });

  async function addWorkspace(){
    const button=requiredElement('#add-workspace', HTMLButtonElement);if(button.disabled)return;button.disabled=true;
    try{const path=await pick('directory',getSession(),localStorage.getItem('howhow.project')??'');if(!path)return;await request(wire.navigation, '/api/navigation',{method:'POST',body:{action:'add_project',project:path}});localStorage.setItem('howhow.project',path);await newChat(path);}
    catch(error){notify(errorMessage(error));projectIntent='workspace';chooseProject();}finally{button.disabled=false;button.focus();}
  }
  async function openProjectFile(){const initial=getSession();if(!initial)return;try{const path=await pick('file',initial);if(path&&getSession()?.id===initial.id)openFile(path);}catch(error){notify(errorMessage(error));}}
  decorateDialog(projectDialog);
  return { newChat, addWorkspace, openProjectFile, chooseProject };
}
