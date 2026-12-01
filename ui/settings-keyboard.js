import { element } from './dom.js';
import { tip } from './popups.js';
import { attachShortcutRecorder, preferences, setPreferences, shortcutConflict, shortcutDefinitions as shortcuts } from './preferences.js';
/** @param {HTMLElement} host @param {() => HTMLDialogElement | undefined} getDialog */
export function renderKeyboardSettings(host, getDialog) {
  const search = element('input', 'field-input howhow-shortcut-search');
  search.type = 'search';
  search.placeholder = search.ariaLabel = '搜索快捷键';
  const problem = element('p', 'dialog-error');
  problem.role = 'alert';
  const list = element('div', 'howhow-shortcut-list');
  const footer = element('div', 'howhow-shortcut-footer');
  const count = element('span', 'detail-metadata');
  const reset = element('button', 'button-button button-outline button-sm', '恢复全部默认');
  reset.type = 'button';
  footer.append(count, reset);
  host.append(search, list, problem, footer);
  /** @type {Map<string,{root:HTMLElement,field:HTMLInputElement,remove:HTMLButtonElement,restore:HTMLButtonElement,label:string,fallback:string}>} */
  const rows = new Map([]);
  function refresh() {
    const current = preferences().shortcuts;
    for (const [id, row] of rows) {
      const value = current[id] ?? row.fallback;
      row.field.value = value || '未绑定';
      row.remove.disabled = !value;
      row.restore.disabled = !Object.hasOwn(current, id);
      const query = search.value.trim().toLowerCase();
      const candidates = [row.label, id.replace(/([a-z])([A-Z])/g, '$1 $2'), value];
      row.root.hidden = !!query && !candidates.some(candidate => {
        const text = candidate.toLowerCase().replace(/\s+/g, '');
        let from = 0;
        for (const char of query.replace(/\s+/g, '')) {
          const at = text.indexOf(char, from);
          if (at < 0) return false;
          from = at + 1;
        }
        return true;
      });
    }
    const total = Object.keys(current).length;
    count.textContent = total ? total + ' 项已自定义' : '';
    reset.disabled = !total;
  }
  /**
   * @param {string} id
   * @param {string | undefined} value
   */
  function change(id, value) {
    const current = preferences().shortcuts;
    const fallback = rows.get(id)?.fallback;
    if (fallback === undefined) return;
    const conflict = value === '' ? undefined : shortcutConflict(id, value ?? fallback, current);
    if (conflict) {
      problem.textContent = '与“' + conflict + '”冲突，请选择其他组合键。';
      return;
    }
    if (value === undefined || value === fallback) delete current[id];
    else current[id] = value;
    setPreferences({shortcuts: current});
    problem.textContent = '';
    refresh();
  }
  for (const [id, [label, fallback]] of Object.entries(shortcuts)) {
    const field = element('input', 'howhow-shortcut-recorder');
    field.readOnly = true;
    field.ariaLabel = label;
    tip(field, '同时按住一至两个普通键，可搭配修饰键。松开第一个键保存。');
    attachShortcutRecorder(field, value => change(id, value), message => { problem.textContent = message; });
    const remove = element('button', 'button-button button-ghost button-sm', '移除');
    const restore = element('button', 'button-button button-ghost button-sm', '恢复默认');
    remove.type = restore.type = 'button';
    remove.ariaLabel = '移除' + label + '的绑定';
    restore.ariaLabel = '恢复' + label + '的默认绑定';
    remove.addEventListener('click', () => change(id, ''));
    restore.addEventListener('click', () => change(id, undefined));
    const root = element('div', 'howhow-shortcut-row');
    const actions = element('div', 'howhow-shortcut-actions');
    actions.append(remove, restore);
    root.append(element('span', 'howhow-shortcut-label', label), field, actions);
    list.append(root);
    rows.set(id, {root, field, fallback, label, remove, restore});
  }
  search.addEventListener('input', refresh);
  reset.addEventListener('click', () => {
    const confirm = element('dialog', 'howhow-shortcut-confirm');
    confirm.ariaLabel = '恢复全部默认';
    confirm.append(element('p', '', '恢复所有可编辑快捷键的默认绑定？'));
    const cancel = element('button', 'button-button button-outline button-sm', '取消');
    const accept = element('button', 'button-button button-primary button-sm', '恢复全部默认');
    confirm.append(cancel, accept);
    const dialog = getDialog();
    if (!dialog) return;
    dialog.append(confirm);
    confirm.addEventListener('close', () => { confirm.remove(); (reset.disabled ? search : reset).focus(); });
    cancel.addEventListener('click', () => confirm.close());
    accept.addEventListener('click', () => { setPreferences({shortcuts:{}}); refresh(); confirm.close(); });
    confirm.showModal();
    cancel.focus();
  });
  refresh();
}
