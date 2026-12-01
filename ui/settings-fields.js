import { element } from './dom.js';
/** @template {string} T @param {readonly (readonly [T, string])[]} values @param {T} value @param {(value: T) => unknown} change */
export function select(values, value, change) {
  const node = element('select', 'howhow-setting-select');
  for (const [id, title] of values) { const option = element('option', '', title); option.value = id; node.append(option); } node.value = value;
  node.addEventListener('change', () => {
    const entry = values.find(([id]) => id === node.value);
    if (entry) change(entry[0]);
  });
  return node;
}
/** @param {string} value @param {(value:string)=>void} update @param {{type?:string}} [options] */
export function input(value, update, { type = 'text' } = {}) {
  const node = element('input', 'field-input');
  node.value = value;
  node.type = type;
  node.addEventListener('change', () => { if (node.checkValidity()) update(node.value); });
  return node;
}
/** @param {number} value @param {(value:number)=>void} update @param {number} min @param {number} max */
export function numberInput(value, update, min, max) {
  const node = input(String(value), text => update(Number(text)), { type: 'number' });
  node.min = String(min);
  node.max = String(max);
  return node;
}
