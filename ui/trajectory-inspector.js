import { renderMessageAttachments } from './attachments.js';
import { copyButton, element } from './dom.js';
import { renderMarkdown } from './markdown.js';
import { isRecord } from './validation.js';

/** @param {unknown} value @param {string} [key] @returns {HTMLElement} */
function jsonNode(value, key = '') {
  /** @type {[string,unknown][]} */
  const entries = Array.isArray(value) ? Array.from(value, (item, index) => [String(index), item])
    : isRecord(value) ? Object.entries(value) : [];
  if (!entries.length) return element('pre', 'howhow-trace-jsonScalar', key + (JSON.stringify(value) ?? ''));
  const group = element('details', 'howhow-trace-json');
  const body = element('div', 'howhow-trace-jsonChildren');
  group.append(element('summary', '', key + (Array.isArray(value) ? '[' + entries.length + ']' : '{' + entries.length + '}')), body);
  group.addEventListener('toggle', () => {
    if (group.open && !body.childElementCount) body.append(...entries.map(([name,item]) => jsonNode(item, name + ': ')));
  });
  return group;
}

/** @param {string} text */
export function traceText(text) {
  const root = element('div', 'howhow-trace-original');
  root.append(element('pre', 'output-page', text), copyButton(text));
  return root;
}

/** @param {unknown} value */
export function traceJson(value) {
  const root = element('div', 'howhow-trace-result');
  const tree = jsonNode(value);
  if (tree instanceof HTMLDetailsElement) tree.open = true;
  root.append(tree, copyButton(JSON.stringify(value, null, 2) ?? ''));
  return root;
}

/** @param {string} text @param {boolean} [reasoning] */
export function tracePreview(text, reasoning = false) {
  const root = element('div', reasoning ? 'howhow-trace-reasoning' : 'howhow-trace-preview');
  renderMarkdown(root, text, reasoning);
  return root;
}

/** @param {string} id @param {string} message @param {import('../types/contracts.js').TrajectoryEvent['attachments']} files */
export function traceAttachments(id, message, files) {
  const root = element('div', 'howhow-trace-attachments');
  for (const file of files) {
    const row = element('div','howhow-trace-attachment');
    const preview = element('div');
    renderMessageAttachments(preview, { id, experience: { attachments: [file], message_attachments: {[message]: [file.id]} } }, message, true);
    const caption = element('div');
    caption.append(element('div','',file.name), element('div','detail-metadata',file.bytes.toLocaleString() + ' B · ' + file.mime));
    row.append(preview, caption);
    root.append(row);
  }
  return root;
}

/** @typedef {{label:string,content:()=>HTMLElement}} Panel */
/** @param {HTMLElement} host @param {Panel[]} panels @param {string} [selected] */
export function traceTabs(host, panels, selected) {
  const tabs = element('div', 'howhow-trace-tabs');
  tabs.role = 'tablist';
  tabs.ariaLabel = '轨迹记录详情';
  const body = element('div', 'howhow-trace-panel');
  body.id = 'trace-' + crypto.randomUUID();
  body.role = 'tabpanel';
  const buttons = panels.map((entry, index) => {
    const button = element('button', 'howhow-trace-tab', entry.label);
    button.type = 'button';
    button.role = 'tab';
    button.id = body.id + '-' + index;
    button.setAttribute('aria-controls', body.id);
    button.addEventListener('click', () => display(index));
    button.addEventListener('keydown', event => {
      const next = { ArrowLeft: (index + panels.length - 1) % panels.length, ArrowRight: (index + 1) % panels.length,
        Home:0, End:panels.length - 1 };
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight' && event.key !== 'Home' && event.key !== 'End') return;
      event.preventDefault();
      display(next[event.key]);
      buttons[next[event.key]]?.focus();
    });
    return button;
  });
  /** @param {number} index */
  function display(index) {
    const panel = panels[index];
    const selectedTab = buttons[index];
    if (!panel || !selectedTab) return;
    host.dataset.traceTab = panel.label;
    buttons.forEach((button, at) => {
      button.ariaSelected = String(at === index);
      button.tabIndex = at === index ? 0 : -1;
    });
    body.setAttribute('aria-labelledby', selectedTab.id);
    body.replaceChildren(panel.content());
  }
  tabs.append(...buttons);
  host.replaceChildren(tabs, body);
  display(Math.max(0, panels.findIndex(panel => panel.label === selected)));
}
