/** @typedef {{label:string,token:string}|{label:string,run:()=>unknown}} Candidate */
/** @typedef {{getSession:()=>import('../types/contracts.js').Session|null,composer:Pick<ReturnType<typeof import('./composer.js').createComposer>,'complete'>,
 * commands:Record<string,{label:string,run:()=>unknown}>,notify:(message:string)=>void,pickFiles:()=>void}} InputOptions */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { element, icon, requiredElement } from './dom.js';
import { request } from './api.js';
import { beforeCaret } from './reference-text.js';
import { tip } from './popups.js';
// Candidates belong to the current caret and session; late results never insert text.
/** @param {InputOptions} options */
export function installInputAssist({getSession,composer,commands,notify,pickFiles}) {
 const editor=requiredElement('#draft');
  /** @type {HTMLDivElement | null | undefined} */
  let root;
 /** @type {{candidate:Candidate,button:HTMLButtonElement}[]} */ let rows=[];
 let active=0;
  /** @type {string | undefined} */
  let marker;let serial=0;
 const launcher = element('button', 'input-add');
 launcher.type = 'button'; launcher.ariaLabel = '添加文件或调用指令';
 launcher.ariaHasPopup = 'listbox'; launcher.ariaExpanded = 'false';
 launcher.append(icon('plus-outline-medium', 14));
 tip(launcher, launcher.ariaLabel, '', 'top');
 requiredElement('.input-tools').prepend(launcher);
 function close(){serial++;root?.remove();root=null;rows=[];launcher.ariaExpanded='false';launcher.removeAttribute('aria-controls');editor.removeAttribute('aria-activedescendant');editor.removeAttribute('aria-controls');editor.ariaExpanded='false';}
 function highlight(){for(const [i,row] of rows.entries()){row.button.ariaSelected=String(i===active);row.button.classList.toggle('model-optionActive',i===active);}const row=rows[active]?.button;if(row){editor.setAttribute('aria-activedescendant',row.id);row.scrollIntoView({block:'nearest'});}}
 /** @param {Candidate | undefined} row */
 function choose(row){if(!row)return;const value=marker;close();if('token' in row){if(value)composer.complete(value,row.token+' ');}else {if(value)composer.complete(value,'');Promise.resolve(row.run()).catch(/** @param {unknown} error */ (error)=>notify(errorMessage(error)));}}
 /** @param {Candidate[]} items @param {string} kind @param {HTMLElement} owner */
 function present(items, kind, owner) {
  root?.remove();root=element('div','surface-surface howhow-input-assist');root.role='listbox';root.ariaLabel=kind;rows=[];active=0;
  for(const [i,candidate] of items.slice(0,60).entries()){
    const button=element('button','model-option',candidate.label);button.type='button';button.role='option';button.id=`howhow-input-candidate-${i}`;
    button.addEventListener('pointerdown',event=>event.preventDefault());button.addEventListener('click',()=>choose(candidate));root.append(button);rows.push({candidate,button});
  }
  if(!rows.length)root.append(element('p','model-empty','没有匹配项'));
  requiredElement('#composer').append(root);owner.ariaExpanded='true';owner.setAttribute('aria-controls',root.id='howhow-input-candidates');highlight();
 }
 const commandItems = () => [{ label: '添加文件或图片', run: pickFiles },
  ...Object.entries(commands).map(([id,row])=>({label:'/'+id+'  '+row.label,run:row.run}))];
 launcher.addEventListener('click', () => {
  if(launcher.ariaExpanded==='true') { close(); return; }
  if(!getSession()) return;
  close();
  marker = undefined;
  present(commandItems(), '命令候选', launcher);
 });
 async function update(){const before=beforeCaret(editor);const match=before&&/(?:^|\s)([@/]([^\s@/()]*))$/.exec(before);const session=getSession()?.id;if(!match?.[1]||!session)return close();
  const token=match[1];marker=token;const own=++serial;const query=(match[2]??'').toLowerCase();
  /** @type {Candidate[]} */ let items=[];
  if(token.startsWith('/'))items=Object.entries(commands).filter(([id,row])=>(id+' '+row.label).toLowerCase().includes(query)).map(([id,row])=>({label:'/'+id+'  '+row.label,run:row.run}));
  else try{const [files,sessions]=await Promise.all([request(wire.fileList, `/api/sessions/${session}/files`,{method:'POST',body:{path:'.',query,limit:60}}),request(wire.sessionList, '/api/sessions')]);
   items=files.entries.map(file=>({label:file.path,token:`@${file.kind==='directory'?'folder':'file'}(${JSON.stringify(file.path)})`}));
   items.push(...sessions.sessions.filter(row=>row.id!==session&&row.navigation?.visibility!=='archived'&&row.title.toLowerCase().includes(query)).slice(0,8).map(row=>({label:'对话 · '+row.title,token:`@session(${JSON.stringify(row.id)})`})));
  }catch(error){if(own===serial)notify(errorMessage(error));return;}
  if(own!==serial||getSession()?.id!==session||beforeCaret(editor)!==before)return;
  present(items, token.startsWith('@')?'引用候选':'命令候选', editor);
 }
 editor.addEventListener('input',event=>{if(!(event instanceof InputEvent)||!event.isComposing)void update();});editor.addEventListener('compositionend',()=>void update());editor.addEventListener('click',()=>void update());
 /** @param {KeyboardEvent} event */
 function keydown(event) {
   if (!root || event.isComposing || event.keyCode === 229 || editor.hasAttribute('data-composer-composing')) return;
   const slash = root.ariaLabel === '命令候选';
   const tab = event.key === 'Tab' && slash && !event.ctrlKey && !event.metaKey && !event.altKey;
   const dismiss = event.key === 'Escape' || (tab && event.shiftKey);
   const arrow = event.key === 'ArrowDown' || event.key === 'ArrowUp';
   const pick = (tab && !event.shiftKey) || (event.key === 'Enter' && !event.shiftKey);
   if (!dismiss && !arrow && !pick) return;
   if (tab && !dismiss && !rows[active]) { close(); return; }
   event.preventDefault();
   event.stopImmediatePropagation();
   if (dismiss) close();
   else if (arrow) {
     active = (active + (event.key === 'ArrowDown' ? 1 : -1) + rows.length) % Math.max(1, rows.length);
     highlight();
   } else choose(rows[active]?.candidate);
 }
 editor.addEventListener('keydown', keydown, true);
 launcher.addEventListener('keydown', keydown);
 document.addEventListener('pointerdown',event=>{if(event.target instanceof Node && !root?.contains(event.target)&&!editor.contains(event.target)&&!launcher.contains(event.target))close();});return {close};
}
