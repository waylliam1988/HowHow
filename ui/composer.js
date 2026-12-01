/** @typedef {import('../types/contracts.js').Draft} Draft */
/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').SessionSummary} SessionSummary */
/** @typedef {import('../types/contracts.js').Run} Run */
/** @typedef {import('../types/contracts.js').Message} Message */
/** @typedef {'steering' | 'next_turn'} DeliveryMode */
/** @typedef {import('./validation.js').Checked<typeof submissionFields>} Submission */
/** @typedef {import('./validation.js').Checked<typeof localDraft>} LocalDraft */
/** @typedef {{ getSession: () => Session | null, onSubmitted: (id: string) => void,
 * onRunState?: (id: string, run: Run, summary?: SessionSummary, latest?: Session) => void,
 * onDraftRestored?: (id: string) => void, notify: ReturnType<typeof import('./notices.js').createNotices>,
 * getAttachments?: () => string[], onAccepted?: (id: string, ids: string[]) => void,
 * onRestoreAttachments?: (id: string, message: string) => void | Promise<void>,
 * deliveryMode?: () => DeliveryMode, attachmentsReady?: () => boolean,
 * loadPromptHistory?: () => Promise<boolean> }} ComposerOptions */
import * as wire from './contracts.js';
import { array, choice, nullable, optional, shape, storedValue, string, errorMessage, delay } from './validation.js';
import { referenceText, renderReferenceText, beforeCaret, placeCaret, textForSubmission } from './reference-text.js';
import { request, httpStatus, httpCode } from './api.js';
import { icon, setText, requiredElement } from './dom.js';
import { tip } from './popups.js';
import { preferences } from './preferences.js';

const submissionFields = shape({
  client_message_id: string, text: string, draft_text: optional(string),
  run_id: nullable(string), mode: optional(choice('steering', 'next_turn')), attachments: optional(array(string)),
});
const localDraft = shape({ text: string, restored_ids: array(string), submission: nullable(submissionFields) });

const prefix = 'howhow.draft.';
/** @type {Map<string, LocalDraft>} */
const records = new Map([]);
/** @type {Map<string, Promise<Draft | undefined>>} */
const saves = new Map([]);

/** @param {string} sessionId @param {Draft} [serverDraft] */
function load(sessionId, serverDraft) {
  const record = records.get(sessionId);
  if (record) return record;
  /** @type {LocalDraft | undefined} */
  let local;
  try { local = storedValue(localStorage.getItem(prefix + sessionId), localDraft); } catch { /* Storage is optional. */ }
  const next = local ?? { text: serverDraft?.text ?? '', restored_ids: serverDraft?.restored_ids ?? [], submission: null };
  records.set(sessionId, next);
  return next;
}

/** @param {string} sessionId */
function persist(sessionId) {
  localStorage.setItem(prefix + sessionId, JSON.stringify(records.get(sessionId)));
}

/** @param {string} sessionId */
function save(sessionId) {
  const record = records.get(sessionId);
  if (!record) return Promise.resolve(undefined);
  const { text } = record;
  const previous = saves.get(sessionId) ?? Promise.resolve();
  const next = previous.catch(() => {}).then(() => request(wire.draft, `/api/sessions/${sessionId}/draft`, { method: 'PUT', body: { text } }));
  saves.set(sessionId, next);
  return next;
}

/** @param {ComposerOptions} options */
export function createComposer({ getSession, onSubmitted, onRunState, onDraftRestored, notify, getAttachments=()=>[], onAccepted=()=>{}, onRestoreAttachments=()=>{}, deliveryMode=()=> 'steering',attachmentsReady=()=>true, loadPromptHistory = async () => false }) {
  const draft = requiredElement('#draft');
  const placeholder = requiredElement('#placeholder');
  const send = requiredElement('#send', HTMLButtonElement);
  /** @type {string | null} */
  let currentSessionId = null;
  let editorPhase = 'plain';
  /** @type {number | undefined} */
  let saveTimer;
  let composing = false;
  /** @type {{sessionId: string, runId: string, phase: 'requesting' | 'settling' | 'unconfirmed'} | null} */
  let stopAttempt = null;
  /** @type {{ index: number; original: string; } | undefined} */
  let recalled;
  const escapeIntervalMs = 500;
  /** @type {{sessionId: string, runId: string, region: Element, pressedAt: number} | undefined} */
  let pendingEscape;

  function text() { return referenceText(draft); }

  /** @param {string} value */
  function showText(value) {
    if (text() === value) return;
    renderReferenceText(draft,value);
    // Programmatic draft recovery intentionally moves the caret to the recovered tail.
    if (document.activeElement === draft) {
      const selection = getSelection(); const range = document.createRange(); range.selectNodeContents(draft); range.collapse(false);
      selection?.removeAllRanges(); selection?.addRange(range);
    }
  }

  function capture() {
    if (!currentSessionId) return;
    const record = load(currentSessionId);
    record.text = text(); persist(currentSessionId);
  }

  function updateControls() {
    const snapshot = getSession();
    const run = snapshot?.runs.at(-1);
    const running = run && run.state.kind !== 'finished';
    const empty = !text().trim();
    placeholder.hidden = !!text() || composing;
    placeholder.textContent = running ? '补充当前任务，下一次请求时带入' : '发送消息，开始编码';
    const primaryStops = !!running && empty && !getAttachments().length;
    const retry = !running && snapshot?.retry_run && empty && !getAttachments().length;
    const stopping = stopAttempt && stopAttempt.sessionId === currentSessionId && stopAttempt.runId === run?.id
      && running && stopAttempt.phase !== 'unconfirmed';
    send.ariaLabel = primaryStops ? stopping && stopAttempt ? stopAttempt.phase === 'requesting' ? '正在请求停止' : '正在停止' : '停止'
      : running ? deliveryMode() === 'next_turn' ? '排队发送' : '插话发送' : retry ? '重试' : '发送';
    send.disabled = !currentSessionId || editorPhase === 'submitting' || !!stopping || (!primaryStops && !retry && ((!getAttachments().length && empty)||!attachmentsReady()));
    const kind = primaryStops ? 'stop' : retry ? 'retry' : 'send';
    if (send.dataset.icon !== kind) {
      send.replaceChildren(icon('primary-' + kind, 16));
      send.dataset.icon = kind;
    }
    tip(send, primaryStops && !stopping ? '停止' : send.ariaLabel, primaryStops && !stopping ? 'Esc Esc' : '');
    if (pendingEscape && (pendingEscape.sessionId !== currentSessionId || pendingEscape.runId !== run?.id || !running
        || snapshot?.commands?.some(command => command.state.kind === 'awaiting_approval'))) resetEscape();
  }

  draft.addEventListener('input', () => {
    recalled = undefined;
    try { capture(); } catch (error) { notify(`本机草稿保存失败，输入仍在页面中：${errorMessage(error)}`); }
    clearTimeout(saveTimer);
    const sessionId = currentSessionId;
    if (sessionId) saveTimer = setTimeout(() => { void save(sessionId).catch(/** @param {unknown} error */ (error) => notify(`草稿后台保存失败：${errorMessage(error)}`)); }, 500);
    updateControls();
  });
  draft.addEventListener('compositionstart', () => { composing = true; draft.dataset.composerComposing = ''; updateControls(); });
  draft.addEventListener('compositionend', () => { composing = false; delete draft.dataset.composerComposing; capture(); updateControls(); });
  draft.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing || composing || event.keyCode === 229) return;
    if (!event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey
        && ['ArrowUp', 'ArrowDown'].includes(event.key) && beforeCaret(draft) === text()) {
      if (recall(event.key === 'ArrowUp' ? 1 : -1)) event.preventDefault();
      return;
    }
    const run = getSession()?.runs.at(-1);
    const running = run && run.state.kind !== 'finished';
    const modified = event.ctrlKey || event.metaKey;
    const enter = running || modified === (preferences().enter === 'ctrl-enter');
    if (event.key === 'Enter' && enter && !event.shiftKey && !event.altKey && !(event.ctrlKey && event.metaKey)) {
      event.preventDefault();
      if (!send.disabled && !event.repeat) void submit(!!running && modified);
    }
  });

  /** @param {number} delta */
  function recall(delta) {
    if (!currentSessionId || editorPhase !== 'plain' || (delta < 0 && !recalled)) return false;
    const snapshot = getSession();
    if (!snapshot) return false;
    const prior = snapshot.messages.filter(message => message.role === 'user' && !message.delivery)
      .map(message => message.blocks.map(block => 'text' in block ? block.text : '').join('')).filter(Boolean).reverse();
    const current = recalled ?? { index: -1, original: text() };
    const index = current.index + delta;
    if (index < -1) return false;
    if (index >= prior.length) {
      if (!snapshot.history_offset) return false;
      const startingText = text();
      const startingRecall = recalled;
      const sessionId = currentSessionId;
      void loadPromptHistory().then(loaded => {
        if (loaded && sessionId === currentSessionId && draft === document.activeElement
            && recalled === startingRecall && text() === startingText) recall(delta);
      });
      return true;
    }
    const value = index === -1 ? current.original : prior[index];
    if (value === undefined) return false;
    recalled = index === -1 ? undefined : { ...current, index };
    showText(value);
    placeCaret(draft, value.length);
    capture();
    updateControls();
    void save(currentSessionId).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error)));
    return true;
  }
  draft.addEventListener('paste', event => {
    const plain = event.clipboardData?.getData('text/plain');
    if (plain !== undefined) {
      event.preventDefault();
      // insertText is still the browser compatibility path that preserves native Undo.
      if(document.execCommand?.('insertText',false,plain))return;
      const selection=getSelection();if(!selection?.rangeCount)return;
      const range=selection.getRangeAt(0);if(!draft.contains(range.commonAncestorContainer))return;
      range.deleteContents();const node=document.createTextNode(plain);range.insertNode(node);range.setStartAfter(node);range.collapse(true);
      selection.removeAllRanges();selection.addRange(range);draft.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:'insertFromPaste',data:plain}));
    }
  });
  requiredElement('[data-composer-card]').addEventListener('mousedown', event => {
    if (event.target instanceof Element && event.target.closest('button, #draft')) return;
    event.preventDefault(); draft.focus();
  });
  send.addEventListener('mousedown', event => event.preventDefault());

  async function stopRun() {
    const snapshot = getSession();
    const run = snapshot?.runs.at(-1);
    if (!snapshot || !snapshot || !run || run.state.kind === 'finished') return;
    if (stopAttempt?.runId === run.id && stopAttempt.phase !== 'unconfirmed') return;
    /** @type {NonNullable<typeof stopAttempt>} */
    const operation = { sessionId: snapshot.id, runId: run.id, phase: 'requesting' };
    stopAttempt = operation; updateControls();
    /** @param {Run | null | undefined} record @param {SessionSummary} [summary] @param {Session} [latest] */
    const publish = (record, summary, latest) => {
      if (!record || record.id !== operation.runId) throw new Error('停止状态未匹配当前运行');
      onRunState?.(operation.sessionId, record, summary, latest);
      return record.state.kind === 'finished';
    };
    let problem = '';
    try {
      try {
        const record = await request(wire.stoppedRun, `/api/runs/${run.id}/stop`, { method: 'POST', signal: AbortSignal.timeout(3000) });
        publish(record);
      } catch (error) { problem = errorMessage(error); }
      operation.phase = 'settling'; updateControls();
      // Acknowledgement and terminal reconciliation work even while SSE is delayed or unavailable.
      const deadline = performance.now() + 8000;
      while (performance.now() < deadline) {
        try {
          const latest = await request(wire.session, `/api/sessions/${operation.sessionId}`, { signal: AbortSignal.timeout(2000) });
          if (publish(latest.runs.find(record => record.id === run.id), latest.summary, latest)) return;
        } catch (error) { problem = errorMessage(error); }
        await delay(300);
      }
      operation.phase = 'unconfirmed';
      if (getSession()?.id === operation.sessionId) notify(`停止尚未确认，草稿已保留，可重试停止。${problem}`);
    } finally {
      if (stopAttempt === operation && operation.phase !== 'unconfirmed') stopAttempt = null;
      updateControls();
    }
  }

  function resetEscape() { pendingEscape = undefined; }

  document.addEventListener('keydown', event => {
    const previous = pendingEscape;
    resetEscape();
    if (event.key !== 'Escape' || event.repeat || event.isComposing || composing || event.keyCode === 229
        || event.defaultPrevented || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey) return;

    const target = event.target;
    if (!(target instanceof Element) || target.closest('.approval-root, [inert], iframe')) return;
    const region = target.closest('#composer, #timeline');
    if (!region || document.querySelector('dialog[open]')) return;

    const session = getSession();
    const run = session?.runs.at(-1);
    if (!session || !run || run.state.kind === 'finished'
        || session.commands?.some(command => command.state.kind === 'awaiting_approval')) return;

    event.preventDefault();
    const pressedAt = performance.now();
    if (previous?.region === region && previous.sessionId === session.id
        && previous.runId === run.id && pressedAt - previous.pressedAt <= escapeIntervalMs) {
      void stopRun();
    } else {
      pendingEscape = { sessionId: session.id, runId: run.id, region, pressedAt };
    }
  });
  ['focusin', 'pointerdown', 'compositionstart'].forEach(type => document.addEventListener(type, resetEscape));
  window.addEventListener('blur', resetEscape);

  /** @param {string} sessionId @param {Submission} submission */
  function confirmSubmission(sessionId, submission) {
    const record = load(sessionId);
    // New typing while the response was in flight is retained verbatim.
    const original = submission.draft_text ?? submission.text;
    if (record.text.startsWith(original)) {
      record.text = record.text.slice(original.length);
      if (currentSessionId === sessionId) showText(record.text);
    }
    record.submission = null; persist(sessionId);
    onAccepted(sessionId,submission.attachments??[]);
    void save(sessionId).catch(/** @param {unknown} error */ (error) => notify(`草稿后台保存失败：${errorMessage(error)}`));
  }

  async function submit(alternateMode = false) {
    const snapshot = getSession(); if (!snapshot || editorPhase === 'submitting') return;
    if (snapshot.retry_run && !text().trim() && !getAttachments().length) {
      editorPhase = 'submitting';
      updateControls();
      try {
        await request(wire.runId, `/api/sessions/${snapshot.id}/retry`, { method: 'POST', body: {
          run_id: snapshot.retry_run, client_message_id: crypto.randomUUID(),
        } });
        onSubmitted(snapshot.id);
      } catch (error) { notify(errorMessage(error)); }
      finally { editorPhase = 'plain'; updateControls(); }
      return;
    }
    const run = snapshot.runs.at(-1);
    if (!text().trim() && !getAttachments().length && run?.state.kind !== 'finished') { await stopRun(); return; }
    capture();
    const sessionId = snapshot.id;
    const record = load(sessionId);
    /** @type {Submission} */
    const submission = record.submission ?? {
      client_message_id: crypto.randomUUID(), draft_text: record.text,
      text: textForSubmission(record.text) || (getAttachments().length?'请查看附件。':''),
      run_id: run && run.state.kind !== 'finished' ? run.id : null,
      mode: alternateMode ? deliveryMode() === 'next_turn' ? 'steering' : 'next_turn' : deliveryMode(),
      attachments: getAttachments(),
    };
    if (!submission.text.trim()) return;
    record.submission = submission;
    persist(sessionId); // Save original + client ID before any network request.
    editorPhase = 'submitting'; updateControls();
    try {
      const { run_id: runId, mode, text, client_message_id: id } = submission;
      const attachments = submission.attachments ?? [];
      const body = { client_message_id: id, text, attachments };
      if (runId && mode === 'next_turn') {
        await request(wire.queueItem, `/api/sessions/${sessionId}/queue`, { method: 'POST', body: { id, text, attachments } });
      } else if (runId) {
        await request(wire.message, `/api/runs/${runId}/steering`, { method: 'POST', body });
      } else {
        await request(wire.runId, `/api/sessions/${sessionId}/runs`, { method: 'POST', body });
      }
      confirmSubmission(sessionId, submission); onSubmitted(sessionId);
    } catch (error) {
      try {
        const latest = await request(wire.session, `/api/sessions/${sessionId}`);
        const accepted = latest.messages.find(message => message.id === submission.client_message_id)??latest.experience?.queue?.find(message=>message.id===submission.client_message_id);
        if (accepted) { confirmSubmission(sessionId, submission); onSubmitted(sessionId); return; }
        const status = httpStatus(error);
        if (status !== undefined && status < 500) {
          // Explicit rejection: no automatic new task. Original text stays available in the draft.
          const original = submission.draft_text ?? submission.text;
          if (record.text !== original && !record.restored_ids.includes(submission.client_message_id)) {
            record.text += (record.text ? '\n\n' : '') + original;
            record.restored_ids.push(submission.client_message_id);
            if (currentSessionId === sessionId) showText(record.text);
          }
          record.submission = null; persist(sessionId);
          void save(sessionId).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error)));
        }
      } catch { /* Keep the original, ID and draft until an explicit retry can be reconciled. */ }
      const detail = httpStatus(error) === 405 ? '当前 HowHow 服务不支持此操作，请更新后重试。' : errorMessage(error);
      notify(`发送未确认，草稿已保留。${detail}`, {
        anchor: requiredElement('[data-composer-card]'),
        tone: 'warning',
        persistent: false,
      });
    } finally { editorPhase = 'plain'; updateControls(); }
  }

  /** @param {string} sessionId */
  async function flush(sessionId) {
    if (currentSessionId === sessionId) { clearTimeout(saveTimer); capture(); }
    await save(sessionId);
  }

  /** @param {Message} message */
  async function restoreSteeringToDraft(message, sessionId = getSession()?.id) {
    if (!sessionId) return;
    try {
      await flush(sessionId);
      const restored = await request(wire.draft, `/api/sessions/${sessionId}/restore-draft/${message.id}`, { method: 'POST' });
      await onRestoreAttachments(sessionId,message.id);
      const record = load(sessionId, restored);
      // Merge into the current local draft, which may have grown while the request was in flight.
      if (!record.restored_ids.includes(message.id)) {
        record.text += (record.text ? '\n\n' : '') + message.blocks.map(block => 'text' in block ? block.text : '').join('');
        record.restored_ids.push(message.id); persist(sessionId);
        if (currentSessionId === sessionId) { showText(record.text); updateControls(); }
        onDraftRestored?.(sessionId);
        await save(sessionId);
      }
    } catch (error) { notify(`恢复草稿失败，原消息仍可查看并再次恢复：${errorMessage(error)}`); }
  }

  /** @param {Message} message */
  async function withdraw(message) {
    const sessionId = getSession()?.id;
    if (!sessionId) return;
    try {
      /** @type {Message} */
      let result;
      try { result = await request(wire.message, `/api/runs/${message.run_id}/steering/${message.id}/withdraw`, { method: 'POST' }); }
      catch (error) {
        if (httpCode(error) === 'AlreadyIncluded') throw error;
        result = await request(wire.message, `/api/runs/${message.run_id}/steering/${message.id}`);
        if (result.delivery?.kind !== 'withdrawn') throw error;
      }
      // A late response belongs to its original chat even after navigation.
      if (result.delivery?.kind === 'withdrawn') await restoreSteeringToDraft(result, sessionId);
    } catch (error) { notify(errorMessage(error)); }
  }

  send.addEventListener('click', () => { void submit(); });
  window.addEventListener('beforeunload', () => { capture(); });

  return {
    /** @param {Session} snapshot */
    open(snapshot) {
      recalled = undefined;
      if (currentSessionId) { capture(); void save(currentSessionId).catch(() => {}); }
      clearTimeout(saveTimer); currentSessionId = snapshot.id;
      draft.contentEditable = 'true';
      const record = load(snapshot.id, snapshot.draft);
      const { submission } = record;
      if (submission && snapshot.messages.some(message => message.id === submission.client_message_id)) confirmSubmission(snapshot.id, submission);
      showText(record.text); updateControls();
    },
    close() {
      if (currentSessionId) { capture(); void save(currentSessionId).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error))); }
      clearTimeout(saveTimer);
      currentSessionId = null;
      draft.contentEditable = 'false';
      showText('');
      updateControls();
    },
    // SSE deliberately never writes the editable node or its selection.
    update: updateControls,
    withdraw,
    /** @param {string} sessionId @param {string} messageId */
    hasRestored: (sessionId, messageId) => records.get(sessionId)?.restored_ids.includes(messageId) ?? false,
    /** @param {string} value */
    quote(value) {
      if (!currentSessionId) return;
      capture(); const record = load(currentSessionId);
      record.text += (record.text ? '\n\n' : '') + `@quote(${JSON.stringify(value)})\n\n`;
      showText(record.text); persist(currentSessionId); updateControls();
      void save(currentSessionId).catch(/** @param {unknown} error */ (error) => notify(errorMessage(error))); draft.focus();
    },
    /** @param {string} value */
    insert(value) {
      if (!currentSessionId) return; capture();const record=load(currentSessionId);record.text+=(record.text?'\n':'')+value;showText(record.text);persist(currentSessionId);updateControls();void save(currentSessionId).catch(/** @param {unknown} error */ (error) =>notify(errorMessage(error)));draft.focus();
    },
    /** @param {string} marker @param {string} value */
    complete(marker, value) {
      if (!currentSessionId) return;
      const before=beforeCaret(draft);if(before===null||!before.endsWith(marker))return;
      const all=text();const start=before.length-marker.length;const next=all.slice(0,start)+value+all.slice(before.length);
      renderReferenceText(draft,next);placeCaret(draft,start+value.length);capture();updateControls();void save(currentSessionId).catch(/** @param {unknown} error */ (error) =>notify(errorMessage(error)));
    },
    stop: stopRun,
    restore: restoreSteeringToDraft,
    focus() { draft.focus(); },
  };
}
