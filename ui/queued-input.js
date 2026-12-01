/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Attachment} Attachment */
/** @typedef {import('../types/contracts.js').QueuedInput} QueuedInput */
/** @typedef {import('./composer.js').DeliveryMode} DeliveryMode */
/** @typedef {{ action: 'remove' | 'resume' } | {action: 'steer', run_id: string} | {action: 'edit', text: string}} QueueAction */
/** @typedef {{row: QueuedInput, item: HTMLLIElement, lead: HTMLElement, attachments: HTMLElement, preview: HTMLElement,
 * status: HTMLElement, actions: HTMLElement, edit: HTMLButtonElement, remove: HTMLButtonElement, resume: HTMLButtonElement,
 * steer: HTMLButtonElement, editor: HTMLTextAreaElement, editActions: HTMLElement, save: HTMLButtonElement,
 * cancel: HTMLButtonElement, images?: AbortController, attachmentSignature?: string}} Entry */
import * as wire from './contracts.js';
import { errorMessage } from './validation.js';
import { humanError } from './errors.js';
import { element, icon, requiredElement } from './dom.js';
import { request, requestResource } from './api.js';
import { iconButton, tip } from './popups.js';

/** @param {HTMLElement} host @param {string} sessionId @param {Attachment[]} files @param {AbortSignal} signal */
function drawAttachments(host, sessionId, files, signal) {
  host.replaceChildren();
  host.hidden = files.length === 0;
  for (const file of files) {
    if (file.mime.startsWith('image/')) {
      const placeholder = element('span', 'queue-thumb');
      placeholder.ariaHidden = 'true';
      tip(placeholder, file.name);
      host.append(placeholder);
      void requestResource(`/api/sessions/${sessionId}/attachments/${file.id}`, { signal })
        .then(response => response.blob()).then(blob => {
          if (signal.aborted) return;
          const url = URL.createObjectURL(blob);
          signal.addEventListener('abort', () => URL.revokeObjectURL(url), { once: true });
          const image = element('img', 'queue-thumb');
          image.alt = file.name;
          tip(image, file.name);
          image.addEventListener('load', () => {
            if (!signal.aborted) placeholder.replaceWith(image);
          }, { once: true });
          image.addEventListener('error', () => URL.revokeObjectURL(url), { once: true });
          image.src = url;
        }).catch(() => { /* Keep the placeholder when a thumbnail is unavailable. */ });
    } else {
      const card = element('span', 'queue-file');
      const glyph = element('span', 'queue-fileIcon');
      glyph.append(icon('file-outline', 16));
      const size = file.bytes < 1024 ? `${file.bytes} B` : `${Math.ceil(file.bytes / 1024)} KiB`;
      card.append(glyph, element('span', 'queue-fileName', file.name), element('span', 'queue-fileSize', size));
      tip(card, file.name);
      host.append(card);
    }
  }
}

/** @param {{getSession: () => Session | null, onSession: (snapshot: Session) => void, notify: (text: string) => void, onModeChange?: () => void}} options */
export function createQueuedInput({ getSession, onSession, notify, onModeChange }) {
  const modeKey = 'howhow.delivery-mode';
  /** @type {DeliveryMode} */
  let mode = localStorage.getItem(modeKey) === 'next_turn' ? 'next_turn' : 'steering';
  /** @param {DeliveryMode} value */
  function setMode(value) {
    mode = value;
    localStorage.setItem(modeKey, mode);
    onModeChange?.();
  }

  const root = element('div', 'queue-dock');
  root.hidden = true;
  root.dataset.queueDock = '';
  const panel = element('div', 'queue-panel');
  const header = element('button', 'queue-header');
  header.type = 'button';
  header.setAttribute('aria-controls', 'queued-messages');
  const lead = element('span', 'queue-lead');
  lead.append(icon('queue-outline', 14));
  const count = element('span', 'queue-count');
  const chevron = element('span', 'queue-chevron');
  header.append(lead, count, chevron);
  const list = element('ul', 'queue-list');
  list.id = 'queued-messages';
  panel.append(header, list);
  root.append(panel);
  requiredElement('#composer').prepend(root);

  /** @type {Map<string, Entry>} */
  const entries = new Map([]);
  /** @type {string | undefined} */
  let sessionId;
  let folded = true;
  /** @type {Entry | undefined} */
  let editing;
  /** @type {{session: string} | undefined} */
  let busy;
  /** @type {string | undefined} */
  let activeRun;

  function drawControls() {
    const total = entries.size;
    const expanded = !folded || !!editing || !!busy;
    root.hidden = total === 0;
    header.hidden = total < 2;
    header.disabled = !!editing || !!busy;
    list.hidden = total > 1 && !expanded;
    count.textContent = `${total} 条待发送消息`;
    if (header.ariaExpanded !== String(expanded)) {
      header.ariaExpanded = String(expanded);
      chevron.replaceChildren(icon(expanded ? 'chevron-down-outline' : 'chevron-up-outline', 14));
    }
    for (const entry of entries.values()) {
      const { state } = entry.row;
      const mutable = state.kind !== 'sending' && !busy;
      const editingHere = editing === entry;
      entry.lead.hidden = total !== 1;
      entry.status.hidden = editingHere || state.kind === 'pending';
      entry.edit.disabled = entry.remove.disabled = entry.resume.disabled = !mutable;
      entry.resume.hidden = state.kind !== 'held';
      entry.steer.disabled = !mutable || !activeRun;
      entry.editor.readOnly = !mutable;
      entry.save.disabled = !mutable || !entry.editor.value.trim();
      entry.cancel.disabled = !mutable;
    }
  }
  header.addEventListener('click', () => { folded = !folded; drawControls(); });

  /** @param {Entry} entry @param {boolean} show */
  function showEditor(entry, show) {
    entry.editor.hidden = entry.editActions.hidden = !show;
    entry.preview.hidden = entry.actions.hidden = show;
    entry.attachments.hidden = show || !entry.attachments.childElementCount;
  }

  /** @param {Entry} entry */
  function endEdit(entry, focus = false) {
    if (editing !== entry) return;
    const restoreFocus = focus && entry.item.contains(document.activeElement);
    editing = undefined;
    showEditor(entry, false);
    drawControls();
    if (restoreFocus) (list.hidden ? header : entry.edit).focus({ preventScroll: true });
  }

  /** @param {Entry} entry @param {QueueAction} body */
  async function action(entry, body) {
    if (!sessionId || busy || entry.row.state.kind === 'sending') return;
    const operation = { session: sessionId };
    busy = operation;
    drawControls();
    let saved = false;
    try {
      await request(wire.queueItem, `/api/sessions/${operation.session}/queue/${entry.row.id}`, { method: 'PUT', body });
      saved = true;
      if (busy !== operation) return;
      const next = await request(wire.session, `/api/sessions/${operation.session}`);
      if (getSession()?.id === operation.session) onSession(next);
    } catch (error) {
      if (getSession()?.id === operation.session) notify(errorMessage(error));
    } finally {
      if (busy === operation) {
        busy = undefined;
        if (saved && body.action === 'edit' && editing === entry) endEdit(entry, true);
        else drawControls();
      }
    }
  }

  /** @param {QueuedInput} row @returns {Entry} */
  function makeEntry(row) {
    const item = element('li', 'queue-row');
    item.dataset.queuedId = row.id;
    const rowLead = element('span', 'queue-lead');
    rowLead.append(icon('queue-outline', 14));
    const attachments = element('span', 'queue-attachments');
    attachments.hidden = true;
    const preview = element('span', 'queue-preview');
    const status = element('span', 'queue-status');
    status.role = 'status';
    const actions = element('div', 'queue-actions');
    const edit = iconButton('edit-outline', '编辑排队消息', 'queue-action');
    const remove = iconButton('trash-outline', '移除', 'queue-action');
    const resume = iconButton('send-outline', '继续发送', 'queue-action');
    const steer = iconButton('send-outline', '插话发送', 'queue-action');
    actions.append(edit, remove, resume, steer);
    const editor = element('textarea', 'queue-editor');
    editor.rows = 1;
    editor.ariaLabel = '编辑排队消息';
    const editActions = element('div', 'queue-actions');
    const save = iconButton('check-outline', '保存排队消息', 'queue-action');
    const cancel = iconButton('close-outline', '取消编辑', 'queue-action');
    editActions.append(save, cancel);
    item.append(rowLead, attachments, preview, editor, status, actions, editActions);

    const entry = { row, item, lead: rowLead, attachments, preview, status, actions, edit, remove, resume, steer,
      editor, editActions, save, cancel };
    showEditor(entry, false);
    edit.addEventListener('click', () => {
      if (editing) endEdit(editing);
      editing = entry;
      editor.value = entry.row.text;
      showEditor(entry, true);
      drawControls();
      editor.focus({ preventScroll: true });
    });
    remove.addEventListener('click', () => void action(entry, { action: 'remove' }));
    resume.addEventListener('click', () => void action(entry, { action: 'resume' }));
    steer.addEventListener('click', () => {
      if (activeRun) void action(entry, { action: 'steer', run_id: activeRun });
    });
    save.addEventListener('click', () => { if (!save.disabled) void action(entry, { action: 'edit', text: editor.value }); });
    cancel.addEventListener('click', () => endEdit(entry, true));
    editor.addEventListener('input', drawControls);
    editor.addEventListener('keydown', event => {
      if (event.isComposing || event.keyCode === 229 || busy) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        endEdit(entry, true);
      } else if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault();
        save.click();
      }
    });
    return entry;
  }

  /** @param {Entry} entry */
  function removeEntry(entry) {
    entry.images?.abort();
    entry.item.remove();
    entries.delete(entry.row.id);
    if (editing === entry) editing = undefined;
  }

  return { mode: () => mode, setMode,
    /** @param {Session | null} snapshot */
    update(snapshot) {
    const latest = snapshot?.runs.at(-1);
    activeRun = latest && !['finished', 'stopping'].includes(latest.state.kind) ? latest.id : undefined;
    if (sessionId !== snapshot?.id) {
      for (const entry of entries.values()) removeEntry(entry);
      sessionId = snapshot?.id;
      folded = true;
      busy = undefined;
    }
    const rows = (snapshot?.experience?.queue ?? []).filter(row => ['pending', 'held', 'sending'].includes(row.state.kind));
    const current = new Set(rows.map(row => row.id));
    for (const entry of entries.values()) if (!current.has(entry.row.id)) removeEntry(entry);
    if (!rows.length) folded = true;
    if (!snapshot || !sessionId) { drawControls(); return; }
    const files = new Map((snapshot.experience?.attachments ?? []).map(file => [file.id, file]));
    for (const [index, row] of rows.entries()) {
      let entry = entries.get(row.id);
      if (!entry) {
        entry = makeEntry(row);
        entries.set(row.id, entry);
      }
      if (list.children[index] !== entry.item) list.insertBefore(entry.item, list.children[index] ?? null);
      entry.row = row;
      const preview = row.text.trim().replace(/\s+/g, ' ');
      if (entry.preview.textContent !== preview) entry.preview.textContent = preview;
      const status = row.state.kind === 'sending' ? '正在发送' : '已保留';
      if (entry.status.textContent !== status) entry.status.textContent = status;
      tip(entry.status, row.state.kind === 'held' && row.state.reason ? humanError(row.state.reason) : status);
      if (editing === entry && row.state.kind === 'sending') endEdit(entry);
      const attachments = (row.attachments ?? []).map(id => files.get(id)).filter(file => file !== undefined);
      const signature = attachments.map(file => file.id).join(',');
      if (signature !== entry.attachmentSignature) {
        entry.attachmentSignature = signature;
        entry.images?.abort();
        entry.images = new AbortController();
        drawAttachments(entry.attachments, sessionId, attachments, entry.images.signal);
      }
      showEditor(entry, editing === entry);
    }
    drawControls();
  } };
}
