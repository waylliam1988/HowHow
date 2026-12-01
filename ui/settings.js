/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Connection} Connection */
/** @typedef {import('../types/contracts.js').Permission} Permission */
/** @typedef {import('./composer.js').DeliveryMode} DeliveryMode */
/** @typedef {{getSession:()=>Session|null,getConnection:()=>Connection|null,openConnection:()=>void,onSession:(data:Session)=>void,
 * notify:(message:string)=>void,deliveryMode:{mode:()=>DeliveryMode,setMode:(mode:DeliveryMode)=>void}}} SettingsOptions */
import * as wire from './contracts.js';
import { errorMessage } from './validation.js';
import { element, focusWithoutRing, icon, requiredElement } from './dom.js';
import { request } from './api.js';
import { preferences, setPreferences } from './preferences.js';
import { preference, setTheme } from './theme.js';
import { tip } from './popups.js';
import { input, numberInput, select } from './settings-fields.js';
import { renderModelSettings } from './settings-models.js';
import { renderKeyboardSettings } from './settings-keyboard.js';

/** @param {SettingsOptions} options */
export function createSettings({ getSession, getConnection, openConnection, onSession, notify, deliveryMode }) {
  /** @type {HTMLDialogElement | undefined} */
  let root;
  /** @type {import('./settings-models.js').SettingsConfig | undefined} */ let config;
  /** @type {{version:string,executable:string} | undefined} */ let shell;
  function close() { root?.close(); }
  const control = (/** @type {string | number | null | undefined} */ label, /** @type {string | Node} */ node, description = '') => {
    const row = element('label', 'font-row'); const text = element('span', 'font-rowText'); text.append(element('span', 'font-title', label)); if (description) text.append(element('span', 'font-desc', description));
    const wrap = element('span', 'font-control'); wrap.append(node); row.append(text, wrap); return row;
  };
  async function save() {
    const current = config;
    if (!current) return;
    const next = await request(wire.settings, '/api/settings', { method: 'PUT', body: current });
    Object.assign(current, next);
    if (config === current) window.dispatchEvent(new Event('howhow-profiles-changed'));
  }
  /** @param {{ append: (arg0: HTMLLabelElement | HTMLDivElement) => void; }} host */
  function general(host) {
    const theme = element('div', 'appearance-cubeRow');
    for (const [id, title, glyph] of /** @type {const} */ ([['light','浅色','light-medium'],['dark','深色','dark-medium'],['system','跟随系统','followsystem-medium']])) {
      const button = element('button', `appearance-themeCube${preference() === id ? ' appearance-selected' : ''}`); button.type = 'button'; button.ariaPressed = String(preference() === id); button.append(icon(glyph,16), document.createTextNode(title));
      button.addEventListener('click', () => { setTheme(id); for (const node of theme.children) { node.classList.toggle('appearance-selected', node === button); node.ariaPressed = String(node === button); } }); theme.append(button);
    }
    const appearance=element('div','appearance-group');appearance.append(element('div','appearance-title','外观'),theme);host.append(appearance);
    const prefs = preferences();
    for (const [role, label] of /** @type {const} */ ([['text','正文'],['code','代码'],['terminal','终端']])) {
      host.append(control(`${label}字号`, numberInput(prefs[`${role}Size`], value => setPreferences({ [`${role}Size`]: value }), 10, 24), '10–24 px'));
      host.append(control(`${label}字体`, input(prefs[`${role}Font`], value => setPreferences({ [`${role}Font`]: value.slice(0,200) })), '多个字体以逗号分隔，留空使用默认字体'));
    }
    host.append(control('发送消息', select([['enter','Enter 发送，Shift+Enter 换行'],['ctrl-enter','Ctrl+Enter 发送，Enter 换行']], prefs.enter, enter => setPreferences({ enter }))));
    host.append(control('运行时按 Enter', select([
      ['steering', '补充当前任务'], ['next_turn', '下一轮排队'],
    ], deliveryMode.mode(), deliveryMode.setMode), '按 Ctrl+Enter 临时使用另一种发送方式。'));
    host.append(control('性能与用量', select([['detailed', '详细'], ['compact', '简洁']],
      prefs.performanceUsage, performanceUsage => setPreferences({ performanceUsage }))));
    const reset = element('button','button-button button-outline button-sm','恢复正文默认宽度'); reset.type='button'; reset.addEventListener('click',()=>setPreferences({width:null})); host.append(control('正文宽度',reset,'也可拖动正文两侧边缘；双击边缘恢复默认宽度'));
  }
  /** @param {HTMLElement} host */
  function models(host) {
    if (config) renderModelSettings(host, config, { getSession, getConnection, openConnection, onSession, notify, close, save });
  }

  /** @param {{ append: (arg0: HTMLLabelElement) => void; }} host */
  function permissions(host) {
    if (!config) return;
    const current = config;
    /** @type {[Permission,string][]} */
    const choices=[['read_only','只读：允许读取，禁止文件修改与命令'],['ask_every_command','每条命令都审批'],['remember_exact','记住本会话已批准的精确命令'],['allow_commands','允许命令执行']];
    host.append(control('新对话默认权限',select(choices,current.permission,async permission=>{const old=current.permission;current.permission=permission;try{await save();}catch(error){current.permission=old;notify(errorMessage(error));}})));
    const session=getSession();if(session)host.append(control('当前对话权限',select(choices,session.experience?.permission??current.permission,async permission=>{try{onSession(await request(wire.session, `/api/sessions/${session.id}/permission`,{method:'PUT',body:permission}));}catch(error){notify(errorMessage(error));}}),'权限更改立即影响下一次工具执行。允许命令执行会跳过命令审批。'));
  }
  /** @param {HTMLElement} host */
  const keyboard = host => renderKeyboardSettings(host, () => root);

  /** @param {{ append: (arg0: HTMLLabelElement, arg1: HTMLParagraphElement) => void; }} host */
  function terminal(host) {
    if (!shell) return;
    host.append(control('实际 PowerShell', element('span', '', `${shell.version} · ${shell.executable}`)),
      element('p', '', '独立终端使用实际 PowerShell。字体与字号在“通用设置”中配置。'));
  }

  /** @type {Map<string, [string,string,(host:HTMLElement)=>void]>} */
  const sections = new Map([
    ['general', ['通用设置', 'settings-medium', general]],
    ['models', ['模型', 'data-medium', models]],
    ['permissions', ['权限', 'settings-medium', permissions]],
    ['shortcuts', ['快捷键', 'settings-medium', keyboard]],
    ['shell', ['终端', 'settings-medium', terminal]],
  ]);
  /** @type {((id:string,focus?:boolean)=>void) | undefined} */
  let selectSection;
  async function show(section = 'general') {
    if (!sections.has(section)) section = 'general';
    if (root?.open) {
      selectSection?.(section, true);
      return;
    }
    config = undefined;
    shell = undefined;
    const previous = document.activeElement;
    const dialog = element('dialog', 'howhow-settings');
    root = dialog;
    dialog.setAttribute('aria-labelledby', 'howhow-settings-title');
    const overlay = element('div', 'settings-overlay');
    const mask = element('div', 'settings-mask');
    mask.ariaHidden = 'true';
    mask.addEventListener('click', close);
    const panel = element('div', 'settings-panel');
    const navTitle = element('div', 'settings-navTitle', '设置');
    navTitle.id = 'howhow-settings-title';
    const nav = element('nav', 'settings-nav');
    nav.ariaLabel = '设置分类';
    const entries = element('div', 'settings-navList');
    nav.append(entries);
    const header = element('div', 'settings-header');
    const exit = element('button', 'settings-close');
    exit.type = 'button';
    exit.ariaLabel = '关闭设置';
    exit.append(icon('close-outline', 14));
    exit.addEventListener('click', close);
    header.append(exit);
    const options = element('div', 'settings-options');
    const body = element('div', 'howhow-settings-body');
    options.append(body);
    panel.append(navTitle, nav, header, options);
    overlay.append(mask, panel);
    dialog.append(overlay);

    /** @type {Map<string,HTMLButtonElement>} */ const buttons = new Map([]);
    /** @type {AbortController} */
    let sectionLoad;
    /** @param {string} id */
    async function drawSection(id) {
      const render = sections.get(id)?.[2];
      if (!render) return;
      const needsConfig = (id === 'models' || id === 'permissions') && !config;
      const needsShell = id === 'shell' && !shell;
      if (!needsConfig && !needsShell) { render(body); return; }
      const controller = new AbortController();
      sectionLoad = controller;
      const { signal } = controller;
      const loading = element('p', 'detail-metadata', '正在读取设置…');
      loading.role = 'status';
      body.append(loading);
      try {
        if (needsConfig) {
          const next = await request(wire.settings, '/api/settings', { signal });
          if (!signal.aborted) config = next;
        } else {
          const next = await request(wire.bootstrap, '/api/bootstrap', { signal });
          if (!signal.aborted) shell = next.shell;
        }
        if (signal.aborted) return;
        body.replaceChildren();
        render(body);
      } catch (error) {
        if (signal.aborted) return;
        const notice = element('p', 'dialog-error', `无法读取设置。${errorMessage(error)}`);
        notice.role = 'alert';
        const retry = element('button', 'button-button button-outline button-md', '重试');
        retry.type = 'button';
        retry.addEventListener('click', () => selectSection?.(id, true));
        body.replaceChildren(notice, retry);
      }
    }
    selectSection = (id, focus = false) => {
      sectionLoad?.abort();
      for (const [key, button] of buttons) {
        if (key === id) button.setAttribute('aria-current', 'true');
        else button.removeAttribute('aria-current');
      }
      body.replaceChildren();
      options.scrollTop = 0;
      void drawSection(id);
      if (focus) focusWithoutRing(buttons.get(id));
    };
    for (const [id, [label, glyph]] of sections) {
      const button = element('button', 'settings-navCell');
      button.type = 'button';
      const seat = element('span', 'settings-navIcon');
      seat.ariaHidden = 'true';
      seat.append(icon(glyph, 16));
      button.append(seat, element('span', 'settings-navLabel', label));
      button.addEventListener('focus', () => button.scrollIntoView({ block: 'nearest', inline: 'nearest' }));
      button.addEventListener('click', () => selectSection?.(id));
      entries.append(button);
      buttons.set(id, button);
    }
    dialog.addEventListener('close', () => {
      sectionLoad?.abort();
      dialog.remove();
      if (root !== dialog) return;
      root = undefined;
      if (previous instanceof HTMLElement && previous.isConnected) focusWithoutRing(previous);
    });
    document.body.append(dialog);
    const active = buttons.get(section);
    if (active) active.autofocus = true;
    dialog.showModal();
    selectSection(section, true);
  }
  return { show, close };
}
