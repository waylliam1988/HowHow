/** @typedef {{textSize:number,codeSize:number,terminalSize:number,textFont:string,codeFont:string,terminalFont:string,
 * enter:'enter'|'ctrl-enter',performanceUsage:'detailed'|'compact',width:number|null,wrap:boolean,shortcuts:Record<string,string>}} Preferences */
import { boolean, choice, nullable, number, optional, record, shape, storedValue, string } from './validation.js';
import { requiredElement } from './dom.js';
export const terminalShortcut = 'Ctrl+' + String.fromCharCode(96);
/** @type {Record<string,[string,string]>} */
export const shortcutDefinitions = {
  newChat: ['新对话','Ctrl+N'], project: ['添加工作区','Ctrl+O'], search: ['搜索对话','Ctrl+K'], sidebar: ['展开／收起左栏','Ctrl+B'],
  rightbar: ['展开／收起右栏','Ctrl+Alt+B'], fullscreen: ['右栏全屏','Ctrl+Alt+Enter'], closeTab: ['关闭右栏页面','Ctrl+Alt+W'], refresh: ['刷新右栏页面','Ctrl+Alt+R'], split: ['右栏分栏','Ctrl+\\'],
  terminal: ['新建终端', terminalShortcut],
};
/** @param {string} fallback */
export function resolveShortcut(fallback){const id=Object.entries(shortcutDefinitions).find(([,row])=>row[1]===fallback)?.[0];return id?(value?.shortcuts?.[id]??fallback):fallback;}
const key = 'howhow.preferences';
const modifiers = /** @type {const} */ (['ctrl', 'alt', 'shift', 'meta']);
/** @type {Map<string,string>} */ const held = new Map([]);
/** @param {KeyboardEvent} event */
function modifierKeys(event) {
  return modifiers.filter(name => event[`${name}Key`]);
}
/** @param {KeyboardEvent} event */
function shortcutKey(event) {
  return event.key === ' ' ? 'Space' : event.key.length === 1 ? event.key.toUpperCase() : event.key;
}
/** @param {KeyboardEvent} event */
function isModifier(event) {
  return ['Control', 'Alt', 'Shift', 'Meta', 'AltGraph'].includes(event.key);
}
window.addEventListener('keydown', event => {
  if (!event.isComposing && !event.repeat && !isModifier(event)) held.set(event.code || event.key, shortcutKey(event));
}, true);
window.addEventListener('keyup', event => held.delete(event.code || event.key), true);
window.addEventListener('blur', () => held.clear());
/** @type {Preferences} */
const defaults = { textSize: 14, codeSize: 11, terminalSize: 13, textFont: '', codeFont: '', terminalFont: '', enter: 'enter', performanceUsage: 'detailed', width: null, wrap: false, shortcuts: {} };
const preferenceFields = shape({
  textSize: optional(number), codeSize: optional(number), terminalSize: optional(number),
  textFont: optional(string), codeFont: optional(string), terminalFont: optional(string),
  enter: optional(choice('enter', 'ctrl-enter')), performanceUsage: optional(choice('detailed','compact')), width: optional(nullable(number)),
  wrap: optional(boolean), shortcuts: optional(record(string)),
});
let value = { ...defaults };
try { value = { ...defaults, ...storedValue(localStorage.getItem(key), preferenceFields) }; }
catch { /* Use the default preferences when storage is unavailable. */ }
export const preferences = () => structuredClone(value);
export function applyPreferences() {
  for(const node of document.querySelectorAll('[data-shortcut-default]')){if (!(node instanceof HTMLElement)) continue; const shortcut=resolveShortcut(node.dataset.shortcutDefault ?? '');if(node.classList.contains('shortcut-keys')){node.replaceChildren();shortcut.split('+').forEach((part,index)=>{if(index){const join=document.createElement('kbd');join.className='shortcut-separator';join.textContent='+';node.append(join);}const key=document.createElement('kbd');key.className='shortcut-key';key.textContent=part;node.append(key);});}else{node.dataset.tooltipKeys=shortcut;node.setAttribute('aria-keyshortcuts',shortcut);}}
  const root = document.documentElement;
  for (const [name, role] of /** @type {const} */ ([['text', 'text'], ['code', 'code'], ['terminal', 'terminal']])) {
    const size = Number(value[`${name}Size`]);
    root.style.setProperty(`--howhow-${role}-size`, `${Number.isFinite(size) ? Math.max(10, Math.min(24, size)) : defaults[`${name}Size`]}px`);
    const font = value[`${name}Font`]; root.style.setProperty(`--howhow-${role}-font`, font || (role === 'text' ? 'var(--howhow-font-family)' : 'var(--howhow-font-family-mono, monospace)'));
  }
  document.body?.style.setProperty('--howhow-content-font-size', `${value.textSize}px`);
  document.body?.style.setProperty('--howhow-code-font-size', 'var(--howhow-code-size)');
  for (const role of /** @type {const} */ (['text', 'code'])) {
    const font = value[`${role}Font`];
    if (font) document.body?.style.setProperty(`--howhow-font-family-${role}`, font);
    else document.body?.style.removeProperty(`--howhow-font-family-${role}`);
  }
  const body = requiredElement('#body');
  if (body) { if (value.width) body.style.setProperty('--howhow-chat-user-width', `${value.width}px`); else body.style.removeProperty('--howhow-chat-user-width'); }
}
/** @param {Partial<Preferences>} next */
export function setPreferences(next) {
  value = { ...value, ...next }; localStorage.setItem(key, JSON.stringify(value)); applyPreferences(); window.dispatchEvent(new Event('howhow-preferences'));
}
/**
 * @param {KeyboardEvent} event
 * @param {string} id
 * @param {string} fallback
 */
export function matchesShortcut(event, id, fallback) {
  const text = value.shortcuts[id] ?? fallback; if (!text) return false;
  const parts = text.toLowerCase().split('+');
  const keys = parts.filter(part => !modifiers.some(modifier => modifier === part));
  if (modifierKeys(event).some(name => !parts.includes(name)) ||
      modifiers.some(name => parts.includes(name) && !event[`${name}Key`])) return false;
  if (keys.length === 1) return [shortcutKey(event).toLowerCase(), event.code?.toLowerCase()].includes(keys[0] ?? '');
  const pressed = [...held.values()].map(key => key.toLowerCase());
  return !event.repeat && pressed.length === keys.length && keys.includes(shortcutKey(event).toLowerCase())
    && keys.every(key => pressed.includes(key));
}

/** @param {HTMLInputElement} field @param {(binding?:string)=>void} save @param {(message:string)=>void} report */
export function attachShortcutRecorder(field, save, report) {
  /** @type {Set<string>} */ const down = new Set([]);
  /** @type {Set<string>} */ const captured = new Set([]);
  /** @type {ReturnType<typeof modifierKeys>} */ let mods = [];
  function clear() { down.clear(); captured.clear(); mods = []; }
  field.addEventListener('blur', clear);
  field.addEventListener('keydown', event => {
    if (event.isComposing || event.keyCode === 229 || event.key === 'Escape' || event.key === 'Tab') return;
    event.preventDefault();
    event.stopPropagation();
    if (isModifier(event) || event.repeat) return;
    if (event.key === 'Backspace' && !modifierKeys(event).length && !down.size) {
      save(undefined);
      return;
    }
    const key = shortcutKey(event);
    if (!down.size) { captured.clear(); mods = modifierKeys(event); }
    down.add(key);
    captured.add(key);
  });
  field.addEventListener('keyup', event => {
    if (!down.delete(shortcutKey(event))) return;
    event.stopPropagation();
    if (!captured.size) return;
    if (captured.size > 2 || [...captured].some(key => key.includes('+'))) {
      report('请录制一至两个同时按住的普通键。');
    } else if (mods.length || captured.size === 2 || !/^[\p{L}\p{N}]$/u.test([...captured][0] ?? '')) {
      save([...mods.map(name => name.charAt(0).toUpperCase() + name.slice(1)), ...captured].join('+'));
    } else {
      report('单个字母或数字请搭配修饰键。');
    }
    captured.clear();
  });
}

/** @param {string} id @param {string} binding @param {Record<string,string>} shortcuts */
export function shortcutConflict(id, binding, shortcuts) {
  /** @param {string} text @returns {[string,string[]]} */
  const split = (text) => {
    const parts = text.toLowerCase().split('+');
    return [parts.filter(part => modifiers.some(modifier => modifier === part)).sort().join('+'), parts.filter(part => !modifiers.some(modifier => modifier === part))];
  };
  const [mods, keys] = split(binding);
  return Object.entries(shortcutDefinitions).find(([other, [, fallback]]) => {
    const value = shortcuts[other] ?? fallback;
    if (other === id || !value) return false;
    const [otherMods, otherKeys] = split(value);
    return mods === otherMods && (keys.every(key => otherKeys.includes(key)) || otherKeys.every(key => keys.includes(key)));
  })?.[1][0];
}
/** @param {HTMLElement} body */
export function createWidthControls(body) {
  const clamp=/** @param {number} width */ (width)=>Math.max(640,Math.min(Math.max(640,body.clientWidth-176),width));
  for (const side of ['left','right']) {
    /** @type {{start:number,last:number,width:number,old:number|null} | undefined} */ let drag;
    const handle=document.createElement('div');handle.className='conversation-widthHandle';handle.dataset.side=side;handle.dataset.widthHandle=side;
    handle.role='separator';handle.tabIndex=0;handle.ariaLabel='调整正文宽度';handle.ariaOrientation='vertical';body.append(handle);
    /** @param {PointerEvent} event */
    function advance(event){
      if (!drag) return;
      const scroller=requiredElement('[data-conversation-scroll]', HTMLElement, body);const scale=parseFloat(getComputedStyle(scroller).paddingInlineEnd)>0?1:2;
      drag.width+=(event.clientX-drag.last)*(side==='left'?-scale:scale);drag.last=event.clientX;
      handle.style.setProperty('--howhow-width-handle-pointer-y',`${event.clientY-handle.getBoundingClientRect().top}px`);
      body.style.setProperty('--howhow-chat-user-width',`${clamp(drag.width)}px`);
    }
    handle.addEventListener('pointerdown',event=>{if(event.button!==0)return;event.preventDefault();handle.setPointerCapture(event.pointerId);handle.dataset.dragging='';drag={start:event.clientX,last:event.clientX,width:requiredElement('#timeline').clientWidth,old:value.width};});
    handle.addEventListener('pointermove',event=>{if(drag&&handle.hasPointerCapture(event.pointerId))advance(event);});
    /** @param {PointerEvent} event */
    function end(event){if(!drag)return;const moved=event.clientX!==drag.start;if(event.type==='pointerup'&&moved)advance(event);const width=event.type==='pointerup'&&moved?clamp(drag.width):drag.old;drag=undefined;delete handle.dataset.dragging;if(handle.hasPointerCapture(event.pointerId))handle.releasePointerCapture(event.pointerId);if(event.type==='pointerup'&&moved)setPreferences({width});else applyPreferences();}
    for(const type of /** @type {const} */ (['pointerup','pointercancel','lostpointercapture']))handle.addEventListener(type,end);
    handle.addEventListener('dblclick',()=>setPreferences({width:null}));
    handle.addEventListener('keydown',event=>{if(!['ArrowLeft','ArrowRight','Home'].includes(event.key))return;event.preventDefault();setPreferences({width:event.key==='Home'?null:clamp((value.width??requiredElement('#timeline').clientWidth)+(event.key==='ArrowRight'?24:-24))});});
    handle.addEventListener('wheel',event=>{if(event.ctrlKey||!event.deltaY)return;const scroller=requiredElement('[data-conversation-scroll]', HTMLElement, body);const scale=event.deltaMode===1?(parseFloat(getComputedStyle(scroller).lineHeight)||16):event.deltaMode===2?scroller.clientHeight:1;scroller.scrollBy({top:event.deltaY*scale});},{passive:true});
  }
  applyPreferences();
}

applyPreferences();
window.addEventListener('storage', event => { if (event.key === key) { try { value = { ...defaults, ...storedValue(event.newValue, preferenceFields) }; applyPreferences(); } catch { /* Existing preferences stay active. */ } } });
