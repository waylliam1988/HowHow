/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Selection} Selection */
/** @typedef {import('../types/contracts.js').Model} Model */
/** @typedef {import('../types/contracts.js').Capability} Capability */
/** @typedef {import('../types/contracts.js').Connection} Connection */
/** @typedef {{getSession:()=>Session|null,getConnection:()=>Connection|null,onSession:(session:Session)=>void,
 * openConnection:()=>void,notify:(message:string)=>void,getCapabilityOverride?:()=>Capability|null}} ModelMenuOptions */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { request } from './api.js';
import { element,icon,setText,focusWithoutRing, requiredElement } from './dom.js';
import { dismissPopup,tip } from './popups.js';
import { formDialog } from './dialogs.js';
import { preference,setTheme } from './theme.js';

const labels={default:'默认',off:'关闭',on:'开启',minimal:'最少',low:'低',medium:'中',high:'高',xhigh:'极高',max:'最高'};
/** @param {ModelMenuOptions} options */
export function createModelMenu({getSession,getConnection,onSession,openConnection,notify,getCapabilityOverride=()=>null}) {
  const trigger = requiredElement('#connection', HTMLButtonElement);
  /** @type {Pick<Model,'id'|'name'|'capability'>[]} */ let catalog = [];
  /** @type {HTMLDivElement | null} */ let root = null;
  let pane = 'root'; let query = ''; let phase = 'idle';
  /** @type {string | undefined} */ let sessionId;let problem='';let nameHint='';let serial=0;
  /** @returns {Selection} */
  const selected=()=>getSession()?.model_selection??{model:getConnection()?.model ?? '',reasoning:getConnection()?.reasoning??'default'};
  const descriptor=()=>catalog.find(model=>model.id===selected().model);
  const name=()=>descriptor()?.name??getSession()?.model_name??nameHint??selected().model;
  /** @returns {Capability} */
  const capability=()=>((selected().model===getConnection()?.model)?getCapabilityOverride():null)??descriptor()?.capability??getConnection()?.reasoning_capability??{kind:'unknown'};
  /** @param {HTMLButtonElement} button */
  function focusRow(button){for(const row of root?.querySelectorAll('.model-cell,.model-option') ?? [])row.classList.toggle('model-optionActive',row===button);}
  function close(restore=true){serial++;root?.remove();root=null;trigger.ariaExpanded='false';trigger.querySelector('.model-chevron')?.classList.remove('model-chevronOpen');if(restore)focusWithoutRing(trigger);}
  /** @param {Selection} selection */
  async function choose(selection){
    if(phase==='saving')return;const id=getSession()?.id;if(!id)return;phase='saving';problem='';trigger.focus();render();
    try{const next=await request(wire.session, `/api/sessions/${id}/model`,{method:'PUT',body:selection});if(getSession()?.id===id)onSession(next);close();}
    catch(error){problem=errorMessage(error);render();}finally{phase='idle';if(root)render();}
  }
  /** @param {string} label @param {string} value @param {() => void} action */
  function cell(label,value,action){const button=element('button','model-cell');button.type='button';button.role='menuitem';button.disabled=phase==='saving';button.append(element('span','model-cellLabel',label),element('span','model-cellValue',value));const arrow=icon('chevron-right-outline');arrow.classList.add('model-cellChevron');button.append(arrow);button.addEventListener('click',action);return button;}
  /** @param {string} next */
  function drill(next){const previous=pane;pane=next;query='';render();if(!root)return;const focus=next==='root'?root.querySelectorAll('button[role=menuitem]')[previous==='effort'?1:0]:root.querySelector('input,[aria-checked=true],button');if(focus instanceof HTMLElement)focus.focus();}
  function render(){
    if(!root)return;
    const focused=root.contains(document.activeElement);const focusIndex=[...root.querySelectorAll('input,button')].findIndex(node => node === document.activeElement);
    root.replaceChildren(element('div','popup-backdrop'));root.classList.toggle('model-settingsMenu',pane==='root');root.ariaBusy=String(phase==='saving');
    if(problem){const error=element('div','model-error',problem);error.role='alert';root.append(error);}
    if(pane==='root'){
      root.append(cell('模型',name()||'选择模型',()=>drill('models')));
      if(capability().kind!=='unknown'||(selected().reasoning??'default')!=='default')root.append(cell('思考强度',labels[selected().reasoning??'default'],()=>drill('effort')));
      root.append(cell('连接与参数','',()=>{close(false);openConnection();}));
    }else{
      const groups=element('div','model-groups scrollable');
      if(pane==='models'){
        const search=element('input','model-search');search.type='text';search.role='searchbox';search.ariaLabel='搜索模型';search.placeholder='搜索模型';search.value=query;
        const row=element('div','model-searchRow');row.append(search);if(catalog.length>4)root.append(row);
        const fill=()=>{groups.replaceChildren();const section=element('section');section.role='group';section.ariaLabel='本地模型';section.append(element('div','model-group-heading','本地模型'));groups.append(section);for(const model of catalog.filter(item=>`${item.name} ${item.id}`.toLowerCase().includes(query.toLowerCase()))){
          const active=selected().model===model.id;const button=element('button',`model-option model-modelOption${active?' model-selected model-optionActive':''}`);button.type='button';button.role='menuitemradio';button.ariaChecked=String(active);button.disabled=phase==='saving';const text=element('span','model-optionCopy');text.append(element('span','model-modelName',model.name));
          button.addEventListener('focus',()=>{for(const sibling of groups.querySelectorAll('.model-option'))sibling.classList.toggle('model-optionActive',sibling===button);});button.addEventListener('mousemove',()=>{if(catalog.length<=4)button.focus();});
          if(catalog.filter(item=>item.name===model.name).length>1)text.append(element('span','model-status',model.id));button.append(text);const check=element('span','model-check');if(active)check.append(icon('check-outline'));button.append(check);tip(button,model.id);button.addEventListener('click',()=>void choose({model:model.id,reasoning:active?selected().reasoning??'default':'default'}));section.append(button);
        }if(section.querySelectorAll('button').length===0)groups.replaceChildren(element('div','model-empty','没有匹配的模型'));};
        search.addEventListener('input',event=>{if(!(event instanceof InputEvent) || !event.isComposing){query=search.value;fill();}});search.addEventListener('compositionend',()=>{query=search.value;fill();});fill();
      }else{
        const cap=capability();
        /** @type {Selection['reasoning'][]} */
        const options=['default',...(cap.kind==='levels'
          ? Object.keys(labels).filter(wire.reasoning).filter(value => value !== 'default' && cap.levels.includes(value))
          : cap.kind==='toggle'?/** @type {const} */ (['off','on']):[])];
        for(const value of options){const active=(selected().reasoning??'default')===value;const button=element('button',`model-option${active?' model-selected':''}`);button.type='button';button.role='menuitemradio';button.ariaChecked=String(active);button.disabled=phase==='saving';const text=element('span','model-optionCopy');text.append(element('span','model-modelName',labels[value]));const check=element('span','model-check');if(active)check.append(icon('check-outline'));button.append(text,check);button.addEventListener('focus',()=>focusRow(button));button.addEventListener('click',()=>void choose({model:selected().model,reasoning:value}));groups.append(button);}
      }
      root.append(groups);
    }
    position();
    if (focused) { const focus = root.querySelectorAll('input,button')[Math.max(0,focusIndex)] ?? root.querySelector('button'); if (focus instanceof HTMLElement) focusWithoutRing(focus); }
  }
  function position(){if(!root)return;const rect=trigger.getBoundingClientRect();root.style.right=`${Math.max(12,innerWidth-rect.right)}px`;root.style.bottom=`${innerHeight-rect.top+8}px`;root.style.top='auto';root.style.left='auto';root.style.maxHeight=`${Math.max(120,rect.top-24)}px`;}
  async function show(){
    if(root){close();return;}const connection = getConnection();if(!connection){openConnection();return;}dismissPopup();pane='root';problem='';sessionId=getSession()?.id;root=element('div','model-menu model-settingsMenu');root.role='menu';root.dataset.menuPopup='';root.dataset.modelMenu='';root.dataset.menuMaterial='translucent';document.body.append(root);trigger.ariaExpanded='true';trigger.querySelector('.model-chevron')?.classList.add('model-chevronOpen');render();trigger.focus();
    const own=++serial;try{const result=await request(wire.catalog, '/api/models',{method:'POST',body:{base_url:connection.base_url,profile_id:getSession()?.experience?.profile_id}});if(own!==serial||!root)return;catalog=result.data;update();render();}catch(error){if(own===serial){problem=errorMessage(error);render();}}
  }
  trigger.addEventListener('click',()=>void show());trigger.ariaHasPopup='menu';
  document.addEventListener('pointerdown',event=>{if(root && event.target instanceof Node && !root.contains(event.target)&&!trigger.contains(event.target))close(false);});
  document.addEventListener('keydown',event=>{
    if(!root||!(event.target instanceof HTMLElement)||event.isComposing||event.keyCode===229)return;
    if(event.key==='Escape'){event.preventDefault();event.stopPropagation();if(pane==='root')close();else drill('root');return;}
    if(!root.contains(event.target)&&event.target!==trigger)return;
    if(event.key==='Tab'){event.preventDefault();if(event.shiftKey){if(pane==='root')close();else drill('root');}else if(event.target===trigger){ const button = root.querySelector('button[aria-checked=true]') ?? root.querySelector('button'); if (button instanceof HTMLElement) button.focus(); }else if(event.target.matches('button'))event.target.click();return;}
    if(event.key==='ArrowLeft'&&event.target.tagName!=='INPUT'){event.preventDefault();drill('root');return;}
    if(['ArrowDown','ArrowUp','Home','End'].includes(event.key)&&!event.ctrlKey&&!event.altKey){const rows=[...root.querySelectorAll('button:not(:disabled)')].filter(node => node instanceof HTMLButtonElement);const at=rows.findIndex(node => node === document.activeElement);let to=event.key==='Home'?0:event.key==='End'?rows.length-1:(at+(event.key==='ArrowDown'?1:-1)+rows.length)%rows.length;event.preventDefault();rows[to]?.focus();}
  },true);
  window.addEventListener('resize',position);
  function update(){if(root&&sessionId!==getSession()?.id)close(false);const value=selected();setText(requiredElement('#connection-label'),value.model?name()||value.model:'连接本地模型');const found = trigger.querySelector('.model-triggerEffort'); let effort = found instanceof HTMLElement ? found : null;if(!effort){effort=element('span','model-triggerEffort');trigger.querySelector('.model-chevron')?.before(effort);}
    const choice=value.reasoning??'default';setText(effort,labels[choice]);effort.hidden=capability().kind==='unknown'&&choice==='default';tip(trigger,[value.model,effort.hidden?'':`思考：${labels[choice]}`].filter(Boolean).join(' · '));tip(effort,'档位由服务控制；关闭后如仍返回思考，将如实显示。修改用于下一轮。');}
  return {
    /** @param {Connection | null} connection @param {string | null} [hint] */
    connectionChanged(connection,hint){catalog=connection?[{id:connection.model,name:hint || connection.model.split('/').at(-1) || connection.model,capability:connection.reasoning_capability??{kind:'unknown'}}]:[];nameHint=hint||connection?.model.split('/').at(-1)||'';this.update();},
    update,
    settings(){
      const dialog=formDialog('设置',form=>{const link=element('button','button-button button-outline button-md','模型连接与参数');link.type='button';link.addEventListener('click',()=>{form.closest('dialog')?.close();openConnection();});form.append(link);
        const group=element('div','appearance-group');group.append(element('div','appearance-title','外观'));const row=element('div','appearance-cubeRow');
        for(const [value,label,glyph]of /** @type {const} */ ([['light','浅色','light-medium'],['dark','深色','dark-medium'],['system','跟随系统','followsystem-medium']])){const button=element('button',`appearance-themeCube${preference()===value?' appearance-selected':''}`);button.type='button';button.ariaPressed=String(preference()===value);button.append(icon(glyph,16),document.createTextNode(label));button.addEventListener('click',()=>{try{setTheme(value);for(const child of row.children){child.classList.toggle('appearance-selected',child===button);child.ariaPressed=String(child===button);}}catch(error){notify(errorMessage(error));}});row.append(button);}group.append(row);form.append(group);
      },()=>{},'完成');const form = dialog.querySelector('form'); if (form) form.style.width='min(680px, 100%)';const settings=requiredElement('#settings', HTMLButtonElement);if(settings){settings.ariaExpanded='true';dialog.addEventListener('close',()=>{settings.ariaExpanded='false';},{once:true});}
    },close,
  };
}
