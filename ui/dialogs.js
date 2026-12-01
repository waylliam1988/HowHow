import { element, icon, focusWithoutRing, requiredElement } from './dom.js';
import { HttpError } from './api.js';
import { errorMessage } from './validation.js';
import { dismissPopup, tip } from './popups.js';

/** @param {HTMLElement | null} host @param {unknown} error */
export function showError(host, error) {
  if (!host) return;
  const message = errorMessage(error);
  host.replaceChildren(element('span', '', message));
  if (error instanceof HttpError && typeof error.details === 'string' && error.details !== message) {
    const details = element('details');
    details.append(element('summary', '', '技术详情'), element('pre', '', error.details));
    host.append(details);
  }
}

/** @param {HTMLDialogElement} dialog */
export function decorateDialog(dialog) {
  if (dialog.classList.contains('howhow-modal')) return dialog;
  const form = requiredElement('form', HTMLFormElement, dialog);
  const title = requiredElement('h2', HTMLHeadingElement, form);
  const actions = requiredElement('.dialog-actions', HTMLElement, form);
  const fields = Array.from(form.children).filter(child => child !== title && child !== actions);

  const close = element('button', 'modal-close');
  close.type = 'button';
  close.ariaLabel = '关闭';
  close.append(icon('close-outline', 14));
  close.addEventListener('click', () => dialog.close());
  tip(close, '关闭', 'Esc');

  const content = element('div', 'modal-content');
  const header = element('div', 'modal-header');
  const body = element('div', 'modal-body');
  title.id ||= `dialog-title-${crypto.randomUUID()}`;
  title.className = 'modal-title';
  header.append(title, close);
  body.append(...fields);
  content.append(header, body);

  for (const field of body.querySelectorAll('input, select')) {
    const frame = element('span', 'field-wrap');
    field.replaceWith(frame);
    frame.append(field);
    field.classList.add('field-input');
  }
  for (const button of body.querySelectorAll('button.quiet')) {
    button.className = 'button-button button-outline button-sm';
  }
  actions.className = 'modal-footer';
  for (const button of actions.querySelectorAll('button')) {
    button.className = 'button-button button-md';
    button.classList.add(button.type === 'submit' ? 'button-primary' : 'button-outline');
  }
  form.className = 'modal-dialog';
  form.replaceChildren(content, actions);
  form.addEventListener('keydown', event => {
    if (event.key === 'Enter' && event.isComposing) event.preventDefault();
  });

  const layer = element('div', 'modal-root');
  const mask = element('div', 'modal-mask');
  mask.addEventListener('click', () => dialog.close());
  layer.append(mask, form);
  dialog.classList.add('howhow-modal');
  dialog.setAttribute('aria-labelledby', title.id);
  dialog.append(layer);
  return dialog;
}

/** @template {HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement | void} T
 * @param {string} title @param {(form: HTMLFormElement) => T} build @param {(field: T) => void | Promise<void>} accept
 */
export function formDialog(title, build, accept, submitLabel = title) {
  dismissPopup(); const root=element('dialog');const form=element('form');const error=element('div','dialog-error');error.role='alert';
  form.append(element('h2','',title));const field=build(form);const actions=element('div','dialog-actions');
  const cancel=element('button','','取消');cancel.type='button';const submit=element('button','',submitLabel);submit.type='submit';actions.append(cancel,submit);form.append(error,actions);root.append(form);decorateDialog(root);document.body.append(root);
  const previous=document.activeElement;let state='editing';
  cancel.addEventListener('click',()=>root.close());root.addEventListener('close',()=>{root.remove();if(previous instanceof HTMLElement && previous.isConnected)focusWithoutRing(previous);});
  root.addEventListener('cancel',event=>{if(state==='saving')event.preventDefault();});
  form.addEventListener('submit',async event=>{event.preventDefault();if(state==='saving')return;state='saving';for(const button of form.querySelectorAll('button'))button.disabled=true;error.textContent='';
    try{await accept(field);root.close();}catch(failure){showError(error,failure);state='editing';for(const button of form.querySelectorAll('button'))button.disabled=false;}
  });root.showModal();if(field?.focus){field.focus();if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) field.select();}else focusWithoutRing(form.querySelector('button'));return root;
}
