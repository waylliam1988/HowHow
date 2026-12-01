/** @typedef {import('../types/contracts.js').Question} Question */
/** @typedef {import('../types/contracts.js').QuestionItem} QuestionItem */
/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {{selected: string[], custom: string, skipped: boolean}} AnswerDraft */
import { array, boolean, count, errorMessage, shape, storedValue, string } from './validation.js';
import * as wire from './contracts.js';
import { request, requestResource } from './api.js';
import { copyButton, element, focusWithoutRing, icon, setText, requiredElement } from './dom.js';
import { humanError } from './errors.js';
import { renderMarkdown } from './markdown.js';
import { iconButton, tip } from './popups.js';

export const questionStatus = {
  pending: '等待回答', continued: '仍可回答', reply_queued: '回答待送入',
  answered: '已回答', batch_answered: '已回答', skipped: '已跳过', cancelled: '已取消',
};

const savedDraft = shape({ ids: array(string), index: count, drafts: array(shape({ selected: array(string), custom: string, skipped: boolean })) });
const recommended = /\s*(?:\((?:recommended|推荐)\)|（(?:recommended|推荐)）)\s*$/i;
/** @param {string} label */
const optionLabel = /** @param {string} label */ (label) => label.replace(recommended, '');
/** @param {string} sessionId @param {string} id */
const draftKey = (/** @type {string} */ sessionId, /** @type {string} */ id) => 'howhow.question-draft.' + sessionId + ':' + id;
/** @param {Question} question */
const editable = ({ state }) => ['pending', 'continued'].includes(state.kind);

/** @param {string} key @param {QuestionItem[]} items @param {Question} question */
function readDraft(key, items, question) {
  try {
    const saved = storedValue(localStorage.getItem(key + '.batch'), savedDraft);
    if (saved?.ids?.length === items.length && Number.isInteger(saved.index)
        && saved.index >= 0 && saved.index < items.length && saved.drafts?.length === items.length
        && items.every((item, index) => {
          const draft = saved.drafts[index];
          return !!draft && saved.ids[index] === item.id
            && draft.selected.every(label => item.options.some(option => option.label === label))
            && typeof draft.custom === 'string' && typeof draft.skipped === 'boolean';
        })) return saved;
    if (!question.questions?.length) {
      const choice = localStorage.getItem(key + '.choice');
      const custom = localStorage.getItem(key) ?? '';
      return { index: 0, drafts: [{ selected: choice ? [choice] : [], custom, skipped: false }] };
    }
  } catch { /* Answer drafts can be used without browser storage. */ }
  return { index: 0, drafts: items.map(item => ({
    selected: (item.multi_select ? item.options : item.options.slice(0, 1))
      .filter(option => recommended.test(option.label)).map(option => option.label),
    custom: '', skipped: false,
  })) };
}

/** @param {Question} question @returns {QuestionItem[]} */
function questionItems(question) {
  return question.questions?.length ? question.questions.map(item => ({ ...item, options: item.options ?? [] })) : [{
    id: question.id, question: question.question ?? '', multi_select: false,
    options: (question.options ?? []).map(label => ({ label })),
  }];
}

/** @param {Question} question @param {QuestionItem[]} items @returns {AnswerDraft[]} */
function recordedDraft(question, items) {
  const answers = 'answers' in question.state ? question.state.answers : [];
  return items.map((item, index) => {
    const answer = answers.find(answer => answer.id === item.id);
    if (answer) return { selected: answer.selected, custom: answer.custom ?? '', skipped: !answer.selected.length && !answer.custom };
    const text = question.state.kind === 'answered' ? question.state.answer : '';
    const selected = !index && item.options.some(option => option.label === text) ? [text] : [];
    return { selected, custom: selected.length ? '' : text, skipped: question.state.kind === 'skipped' };
  });
}

/** @param {HTMLElement} owner @param {HTMLElement} copy @param {string} kind */
function copyToggle(owner, copy, kind) {
  const toggle = iconButton('chevron-down-outline', '展开', 'question-iconButton question-copyToggle question-' + kind);
  toggle.setAttribute('aria-controls', copy.id);
  toggle.setAttribute('aria-describedby', copy.id);
  toggle.ariaExpanded = 'false';
  toggle.addEventListener('click', () => {
    const expanded = owner.toggleAttribute('data-expanded');
    const label = expanded ? '收起' : '展开';
    toggle.ariaExpanded = String(expanded);
    toggle.ariaLabel = label;
    tip(toggle, label, '', 'top');
    toggle.replaceChildren(icon(expanded ? 'chevron-up-outline' : 'chevron-down-outline', 16));
  });
  return toggle;
}

/** @param {AnswerDraft | undefined} draft */
const answered = draft => !!draft && (draft.selected.length > 0 || !!draft.custom.trim());
/** @param {KeyboardEvent} event */
const composing = /** @param {KeyboardEvent} event */ (event) => event.isComposing || event.keyCode === 229;

/** @param {string} sessionId @param {Question} question */
function attachCountdown(sessionId, question) {
  const controller = new AbortController();
  const endpoint = '/api/sessions/' + sessionId + '/questions/' + question.id + '/wait';
  const key = draftKey(sessionId, question.id) + '.hold';
  const frame = shape({ claim: string, remaining_ms: count });
  /** @type {string | undefined} */
  let claim;
  let deadline = question.wait?.kind === 'running' ? question.wait.deadline_ms : 0;
  /** @type {number | undefined} */
  let paused;
  let held = localStorage.getItem(key) === 'true';
  let timer = 0;
  function schedule() {
    clearTimeout(timer);
    if (!claim || held || paused !== undefined || controller.signal.aborted) return;
    timer = window.setTimeout(async () => {
      try {
        if (!claim) return;
        await request(wire.question, endpoint, { method: 'PUT', body: { claim }, signal: controller.signal });
      } catch {
        if (!controller.signal.aborted) {
          deadline = Date.now() + 500;
          schedule();
        }
      }
    }, Math.max(0, deadline - Date.now()));
  }
  async function connect() {
    while (!controller.signal.aborted) {
      try {
        const response = await requestResource(endpoint, { signal: controller.signal });
        const reader = response.body?.pipeThrough(new TextDecoderStream()).getReader();
        if (!reader) return;
        let pending = '';
        try {
          for (;;) {
            const { done, value } = await reader.read();
            if (done) return;
            if (claim) continue;
            pending += value;
            const line = pending.split('\n').find(line => line.startsWith('data:') && line.endsWith('}'));
            if (!line) continue;
            const received = storedValue(line.slice(5), frame);
            if (!received) return;
            claim = received.claim;
            if (paused !== undefined) paused = received.remaining_ms;
            else deadline = Date.now() + received.remaining_ms;
            schedule();
          }
        } finally { await reader.cancel().catch(() => {}); }
      } catch {
        claim = undefined;
        clearTimeout(timer);
        if (!controller.signal.aborted) {
          /** @type {Promise<void>} */
          const pause = new Promise(resolve => setTimeout(resolve, 500));
          await pause;
        }
      }
    }
  }
  void connect();
  return {
    read() { return { held, paused: paused !== undefined, remaining: paused ?? Math.max(0, deadline - Date.now()) }; },
    /** @param {boolean} focused */
    focus(focused) {
      if (focused && paused === undefined) paused = Math.max(0, deadline - Date.now());
      if (!focused && paused !== undefined) {
        deadline = Date.now() + paused;
        paused = undefined;
      }
      schedule();
    },
    hold() {
      held = true;
      localStorage.setItem(key, 'true');
      schedule();
    },
    close() { clearTimeout(timer); controller.abort(); },
  };
}

/** @param {Question} initial @param {string} sessionId @param {() => void} close @param {ReturnType<typeof attachCountdown> | undefined} countdown */
function createCard(initial, sessionId, close, countdown) {
  let question = initial;
  const items = questionItems(question);
  const legacy = !question.questions?.length;
  const review = !editable(question);
  const key = draftKey(sessionId, question.id);
  const saved = review ? { index: 0, drafts: recordedDraft(question, items) } : readDraft(key, items, question);
  const drafts = saved.drafts;
  let index = saved.index;
  let minimized = false;
  let busy = false;
  const endpoint = '/api/sessions/' + sessionId + '/questions/' + question.id;

  const root = element('div', 'question-frame');
  const form = element('form', 'question-card');
  const header = element('header', 'question-header');
  const headingBlock = element('div', 'question-headingBlock');
  const eyebrow = element('div', 'question-eyebrow');
  const heading = element('h2', 'question-title question-titlePreview');
  heading.id = 'question-' + question.id;
  form.setAttribute('aria-labelledby', heading.id);
  const titleWrap = element('div', 'question-questionTitle');
  /** @type {Map<Element, HTMLElement>} */
  const copyOwners = new Map([]);
  const measureCopy = new ResizeObserver(entries => {
    for (const { target } of entries) {
      const owner = copyOwners.get(target);
      if (owner && !owner.hasAttribute('data-expanded')) {
        owner.toggleAttribute('data-copy-overflow', target.scrollHeight > target.clientHeight);
      }
    }
  });
  const detail = element('div', 'question-detail');
  const actions = element('div', 'question-headerActions');
  const status = element('span', 'question-waitStatus');
  const hold = element('button', 'button-button button-outline button-md question-waitButton', '慢慢回答');
  hold.type = 'button';
  const collapse = iconButton('chevron-down-outline', '收起提问', 'question-iconButton');
  const dismiss = iconButton('close-outline', '关闭提问', 'question-iconButton');
  dismiss.replaceChildren(icon('close-outline', 15));
  const body = element('div', 'question-body');
  body.dataset.questionScroll = '';
  const choices = element('div', 'question-options');
  choices.ariaLabel = '回答选项';
  const field = element('div', 'question-field');
  const input = element('textarea', 'question-fieldInput');
  input.rows = 1;
  input.ariaLabel = '自定义回答';
  input.placeholder = '输入你的答案';
  const footer = element('footer', 'question-footer');
  const pager = element('div', 'question-pager');
  const previous = iconButton('chevron-left-outline', '上一题', 'question-iconButton');
  const progress = element('span', 'question-progress');
  const progressIndex = document.createTextNode('');
  progress.append(progressIndex, document.createTextNode(' / '), document.createTextNode(String(items.length)));
  const next = iconButton('chevron-right-outline', '下一题', 'question-iconButton');
  previous.replaceChildren(icon('chevron-left-outline', 14));
  next.replaceChildren(icon('chevron-right-outline', 14));
  const feedback = element('span', 'question-feedback');
  feedback.role = 'alert';
  const footerActions = element('div', 'question-footerActions');
  const skip = element('button', 'button-button button-outline button-md', '跳过');
  skip.type = 'button';
  const submit = element('button', 'button-button button-primary button-md', '提交回答');
  submit.type = 'submit';

  field.append(input);
  headingBlock.append(eyebrow);
  actions.append(status, hold, collapse, dismiss);
  header.append(headingBlock, actions);
  body.append(titleWrap, detail, choices);
  pager.append(previous, progress, next);
  footerActions.append(skip, submit);
  footer.append(pager, feedback, footerActions);
  form.append(header, body, footer);
  root.append(form);

  function saveDraft() {
    if (review) return;
    try {
      localStorage.setItem(key + '.batch', JSON.stringify({ ids: items.map(item => item.id), index, drafts }));
    } catch { /* Keep the draft in memory. */ }
  }

  function syncWait() {
    const wait = question.state.kind === 'pending' ? countdown?.read() : undefined;
    hold.hidden = !wait || wait.held;
    hold.disabled = busy;
    let text = review ? questionStatus[question.state.kind] : '';
    if (question.state.kind === 'continued') text = '已继续工作，仍可回答';
    else if (wait?.held) text = '会一直等你回答';
    else if (wait) {
      const seconds = Math.ceil(wait.remaining / 1000);
      text = wait.paused ? '已暂停 · 剩余 ' + seconds + ' 秒' : seconds + ' 秒后继续工作';
    }
    status.hidden = !text;
    setText(status, text);
  }

  function engage() {
    countdown?.hold();
    syncWait();
  }

  /** @param {boolean} nextFocused */
  function setFocus(nextFocused) {
    countdown?.focus(nextFocused);
    syncWait();
  }

  function refreshControls() {
    const locked = busy || review;
    const draft = drafts[index];
    const questionItem = items[index];
    if (!questionItem || !draft) return;
    body.hidden = minimized;
    footer.hidden = minimized;
    footerActions.hidden = review;
    headingBlock.hidden = !minimized && !questionItem.header;
    collapse.ariaExpanded = String(!minimized);
    const label = minimized ? '展开提问' : '收起提问';
    collapse.ariaLabel = label;
    tip(collapse, label);
    collapse.replaceChildren(icon(minimized ? 'chevron-up-outline' : 'chevron-down-outline', 18));
    input.disabled = locked;
    skip.disabled = locked;
    submit.disabled = locked || !answered(draft);
    dismiss.disabled = collapse.disabled = busy;
    previous.disabled = busy || index === 0;
    next.disabled = busy || index === items.length - 1;
    progressIndex.data = String(index + 1);
    setText(submit, busy ? '正在提交…' : index < items.length - 1 ? '下一题' : '提交回答');
    form.ariaBusy = String(busy);
    for (const button of choices.querySelectorAll('button[data-choice]')) {
      if (!(button instanceof HTMLButtonElement)) continue;
      const option = questionItem.options[Number(button.dataset.choice)];
      if (!option) continue;
      const selected = draft.selected.includes(option.label);
      button.disabled = locked;
      button.ariaChecked = String(selected);
      button.ariaPressed = legacy ? String(selected) : null;
      button.parentElement?.classList.toggle('question-optionSelected', selected && !questionItem.multi_select);
      button.parentElement?.classList.toggle('question-optionRowInteractive', !locked);
      if (questionItem.multi_select) {
        const check = button.firstElementChild;
        if (check?.classList.toggle('question-checkboxChecked', selected)) {
          if (!check.firstChild) check.append(icon('check-outline', 12));
        } else check?.replaceChildren();
      }
    }
    const custom = field.parentElement;
    if (custom?.classList.contains('question-customRow')) {
      custom.classList.toggle('question-customRowActive', draft.custom !== '');
      custom.classList.toggle('question-customRowYielded', !questionItem.multi_select && draft.selected.length > 0);
      const indicator = custom.firstElementChild;
      if (questionItem.multi_select) {
        indicator?.classList.toggle('question-checkboxChecked', draft.custom !== '');
        if (draft.custom && indicator && !indicator.firstChild) indicator.append(icon('check-outline', 12));
        if (!draft.custom) indicator?.replaceChildren();
      }
    }
    syncWait();
  }

  function drawPage() {
    const item = items[index];
    const draft = drafts[index];
    if (!item || !draft) return;
    measureCopy.disconnect();
    copyOwners.clear();
    setText(eyebrow, item.header ?? '');
    eyebrow.hidden = !item.header;
    setText(heading, item.question);
    titleWrap.removeAttribute('data-expanded');
    titleWrap.removeAttribute('data-copy-overflow');
    titleWrap.replaceChildren(heading, copyToggle(titleWrap, heading, 'questionToggle'));
    copyOwners.set(heading, titleWrap);
    detail.hidden = !item.detail;
    if (item.detail) renderMarkdown(detail, item.detail);
    choices.role = item.multi_select ? 'group' : 'radiogroup';
    const wasTyping = document.activeElement === input;
    const rows = item.options.map((option, optionIndex) => {
      const row = element('div', 'question-optionRow');
      const button = element('button', 'question-option');
      button.type = 'button';
      button.dataset.choice = String(optionIndex);
      if (!legacy) button.role = item.multi_select ? 'checkbox' : 'radio';
      const label = optionLabel(option.label);
      button.ariaLabel = label;
      const indicator = element('span', item.multi_select ? 'question-checkbox' : 'question-number',
        item.multi_select ? undefined : optionIndex + 1);
      indicator.ariaHidden = 'true';
      const copy = element('span', 'question-optionCopy');
      const line = element('span', 'question-optionLine');
      line.append(element('span', 'question-optionLabel', label));
      if (recommended.test(option.label)) line.append(element('span', 'question-badge', '推荐'));
      copy.append(line);
      button.append(indicator, copy);
      row.append(button);
      if (option.description?.trim()) {
        const description = element('span', 'question-description', option.description);
        description.id = heading.id + '-option-' + optionIndex;
        button.setAttribute('aria-describedby', description.id);
        copy.append(description);
        row.append(copyToggle(row, description, 'descriptionToggle'));
        copyOwners.set(description, row);
      }
      button.addEventListener('click', () => {
        engage();
        draft.skipped = false;
        if (item.multi_select) {
          draft.selected = draft.selected.includes(option.label)
            ? draft.selected.filter(label => label !== option.label) : [...draft.selected, option.label];
        } else {
          draft.selected = [option.label];
          draft.custom = input.value = '';
          if (index < items.length - 1) { showPage(index + 1); return; }
        }
        saveDraft();
        setText(feedback, '');
        refreshControls();
      });
      button.addEventListener('keydown', event => {
        if (event.key !== 'Enter' || composing(event)) return;
        event.preventDefault();
        void submitBatch();
      });
      return row;
    });
    if (review && (draft.skipped || question.state.kind === 'cancelled')) {
      rows.push(element('p', 'question-reviewNote',
        draft.skipped ? '这道问题当时被跳过。' : '此问题已取消。'));
    }
    input.value = draft.custom;
    field.classList.toggle('question-customInline', !!item.options.length);
    field.classList.toggle('question-customBlock', !item.options.length);
    if (!review || draft.custom) {
      if (item.options.length) {
        const custom = element('div', 'question-customRow');
        const indicator = element('span', item.multi_select ? 'question-checkbox' : 'question-number');
        indicator.ariaHidden = 'true';
        if (!item.multi_select) indicator.append(icon('edit-outline', 12));
        custom.append(indicator, field);
        rows.push(custom);
      } else rows.push(field);
    }
    choices.replaceChildren(...rows);
    for (const copy of copyOwners.keys()) measureCopy.observe(copy);
    body.scrollTop = 0;
    refreshControls();
    if (wasTyping && !input.disabled) focusWithoutRing(input);
  }

  /** @param {number} value */
  function showPage(value) {
    index = value;
    setText(feedback, '');
    saveDraft();
    drawPage();
  }

  async function submitBatch() {
    if (busy || review) return;
    const missing = drafts.findIndex(draft => !answered(draft) && !draft.skipped);
    if (missing !== -1) {
      showPage(missing);
      setText(feedback, '请先完成这道问题。');
      return;
    }
    const answers = items.map((item, index) => {
      const draft = drafts[index];
      const custom = draft?.custom.trim();
      return { id: item.id, selected: draft?.selected ?? [], ...(custom ? { custom } : {}) };
    });
    const payload = legacy
      ? drafts[0]?.skipped ? { skip: true } : { answer: answers[0]?.custom ?? answers[0]?.selected[0] }
      : { answers };
    busy = true;
    setText(feedback, '');
    refreshControls();
    try {
      await request(wire.question, endpoint, { method: 'PUT', body: payload });
    } catch (error) {
      busy = false;
      setText(feedback, humanError(errorMessage(error)));
      refreshControls();
    }
  }

  function advance() {
    if (busy || review) return;
    if (!answered(drafts[index])) {
      setText(feedback, '请选择一个选项或填写自定义答案。');
      return;
    }
    if (index < items.length - 1) showPage(index + 1);
    else void submitBatch();
  }

  hold.addEventListener('click', engage);
  dismiss.addEventListener('click', close);
  collapse.addEventListener('click', () => {
    minimized = !minimized;
    root.toggleAttribute('data-minimized', minimized);
    form.classList.toggle('question-cardMinimized', minimized);
    heading.classList.toggle('question-titlePreview', !minimized);
    if (minimized) headingBlock.append(heading);
    else titleWrap.prepend(heading);
    refreshControls();
  });
  previous.addEventListener('click', () => showPage(index - 1));
  next.addEventListener('click', () => showPage(index + 1));
  body.addEventListener('focusin', () => setFocus(true));
  body.addEventListener('focusout', event => {
    if (!(event.relatedTarget instanceof Node && body.contains(event.relatedTarget))) setFocus(false);
  });
  const focusWindow = () => setFocus(!document.hidden && document.hasFocus() && body.contains(document.activeElement));
  const blurWindow = () => setFocus(false);
  window.addEventListener('focus', focusWindow);
  window.addEventListener('blur', blurWindow);
  document.addEventListener('visibilitychange', focusWindow);
  input.addEventListener('input', () => {
    engage();
    const draft = drafts[index];
    if (!draft) return;
    if (!items[index]?.multi_select) draft.selected = [];
    draft.custom = input.value;
    draft.skipped = false;
    saveDraft();
    setText(feedback, '');
    refreshControls();
  });
  input.addEventListener('keydown', event => {
    if (event.key !== 'Enter' || event.shiftKey || composing(event)) return;
    event.preventDefault();
    advance();
  });
  skip.addEventListener('click', () => {
    engage();
    drafts[index] = { selected: [], custom: '', skipped: true };
    saveDraft();
    if (index < items.length - 1) showPage(index + 1);
    else void submitBatch();
  });
  form.addEventListener('submit', event => { event.preventDefault(); advance(); });

  drawPage();
  const clock = setInterval(syncWait, 200);
  return {
    root, dismiss, input,
    autoFocus: () => !review && !items[index]?.options.length && !question.wait,
    /** @param {{ state: { kind: string; }; }} next */
    /** @param {Question} next */
    update(next) {
      const continued = next.state.kind === 'continued' && question.state.kind === 'pending';
      question = next;
      if (continued && busy) {
        busy = false;
        setText(feedback, '工作已继续，可以在这里补答。');
        refreshControls();
      } else syncWait();
    },
    destroy() {
      setFocus(false);
      clearInterval(clock);
      measureCopy.disconnect();
      window.removeEventListener('focus', focusWindow);
      window.removeEventListener('blur', blurWindow);
      document.removeEventListener('visibilitychange', focusWindow);
      root.remove();
    },
  };
}

/** @param {{onRestoreFocus: () => void}} options */
export function createQuestionComposer({ onRestoreFocus }) {
  const editor = requiredElement('#composer');
  /** @type {{id:string, timer:ReturnType<typeof attachCountdown>} | undefined} */
  let countdown;
  /** @type {string | undefined} */
  let sessionId;
  /** @type {Question[]} */
  let questions = [];
  /** @type {Set<string>} */
  let dismissed = new Set([]);
  /** @type {Question | undefined} */
  let opened;
  /** @type {{question: Question, card: ReturnType<typeof createCard>} | undefined} */
  let mounted;

  function render(reveal = false) {
    const question = opened ?? questions.find(item => editable(item) && !dismissed.has(item.id));
    if (mounted && question && mounted.question.id === question.id && editable(mounted.question) === editable(question)) {
      if (question) {
        mounted.question = question;
        mounted.card.update(question);
      }
      return;
    }
    const hadFocus = mounted?.card.root.contains(document.activeElement);
    const editorFocused = editor.contains(document.activeElement);
    mounted?.card.destroy();
    mounted = undefined;
    editor.hidden = !!question;
    if (!question) {
      if (hadFocus || document.activeElement === document.body) onRestoreFocus();
      return;
    }
    if (!sessionId) return;
    const card = createCard(question, sessionId, () => {
      if (mounted && editable(mounted.question)) dismissed.add(mounted.question.id);
      opened = undefined;
      render();
    }, countdown?.id === question.id ? countdown.timer : undefined);
    editor.after(card.root);
    mounted = { question, card };
    if (reveal) focusWithoutRing(card.autoFocus() ? card.input : card.dismiss);
    else if (card.autoFocus() && (hadFocus || editorFocused || document.activeElement === document.body)) focusWithoutRing(card.input);
  }

  return {
    /** @param {Session | null} snapshot */
    update(snapshot) {
      const nextId = snapshot?.id;
      if (sessionId !== nextId) {
        mounted?.card.destroy();
        countdown?.timer.close();
        countdown = undefined;
        mounted = undefined;
        editor.hidden = false;
        sessionId = nextId;
        dismissed = new Set([]);
        opened = undefined;
        questions = [];
      }
      const next = snapshot?.experience?.questions ?? [];
      if (nextId && next !== questions) {
        for (const item of questions) {
          const settled = next.find(question => question.id === item.id && !editable(question));
          if (!settled || !editable(item)) continue;
          if (opened?.id === item.id) opened = undefined;
          try {
            const key = draftKey(nextId, item.id);
            for (const suffix of ['', '.choice', '.batch', '.hold']) localStorage.removeItem(key + suffix);
          } catch { /* Storage is optional. */ }
        }
        const openQuestion = opened;
        if (openQuestion) opened = next.find(question => question.id === openQuestion.id) ?? openQuestion;
        questions = next;
      }
      const timed = next.find(item => item.state.kind === 'pending' && item.wait?.kind === 'running');
      if (countdown?.id !== timed?.id) {
        countdown?.timer.close();
        countdown = timed && nextId ? { id: timed.id, timer: attachCountdown(nextId, timed) } : undefined;
      }
      render();
    },
    /** @param {Question} question */
    open(question) {
      opened = question;
      dismissed.delete(question.id);
      render(true);
    },
  };
}

/**
 * @param {{ id: string | undefined; }} question
 * @param {string | number | Date} timestamp
 */
/** @param {Question} question @param {number | null | undefined} timestamp */
export function questionReply(question, timestamp) {
  const row = element('div', 'chat-flowItem question-reply');
  row.dataset.chatFlowKind = 'user';
  row.dataset.questionReply = question.id;
  row.role = 'group';
  row.ariaLabel = '问题与回答';
  const stack = element('div', 'question-replyWidth');
  const bubble = element('div', 'bubble-bubble');
  const details = element('dl', 'question-replyDetails');
  const items = questionItems(question);
  const drafts = recordedDraft(question, items);
  const copies = items.map((item, index) => {
    const draft = drafts[index];
    const reply = [...(draft?.selected ?? []).map(optionLabel), draft?.custom].filter(Boolean).join(', ') || '已跳过';
    const group = element('div', 'question-replyItem');
    const prompt = element('dt', 'question-replyPrompt');
    if (item.header && item.header !== item.question) prompt.append(element('span', 'question-replyHeader', item.header));
    prompt.append(element('span', '', item.question));
    group.append(prompt, element('dd', 'question-replyAnswer', reply));
    details.append(group);
    return [item.question, reply].join('\n');
  });
  bubble.append(details);
  const actions = element('div', 'question-replyActions');
  if (timestamp) {
    const time = new Date(timestamp).toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' });
    actions.append(element('span', 'question-replyTime', time));
  }
  actions.append(copyButton(copies.join('\n\n'), 'actions-action question-replyCopy'));
  stack.append(bubble);
  row.append(stack, actions);
  return row;
}
