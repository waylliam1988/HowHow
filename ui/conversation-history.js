/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {{scroller:HTMLElement, transcript:HTMLElement,
 * scroll:ReturnType<typeof import('./scroll-controller.js').createScrollController>,
 * getSession:()=>Session|null, getGeneration:()=>number, renderSnapshot:(snapshot:Session)=>void,
 * notify:ReturnType<typeof import('./notices.js').createNotices>}} HistoryOptions */
import * as wire from './contracts.js';
import { request } from './api.js';
import { element } from './dom.js';
import { number, shape, storedValue, string, errorMessage } from './validation.js';
import { uiStorage } from './ui-state.js';

/** @param {HistoryOptions} options */
export function createConversationHistory({scroller, transcript, scroll, getSession, getGeneration, renderSnapshot, notify}) {
  const previousPage = element('button', 'chat-historyPage quiet', '加载更早的对话');
  previousPage.type = 'button';
  previousPage.hidden = true;
  transcript.before(previousPage);
  previousPage.addEventListener('click', () => void loadOlder());
  /** @type {Promise<Session> | undefined} */
  let loadingPage;
  /** @type {number | undefined} */
  let readingTimer;
  let restoringPosition = false;
  const turnAnchor = /** @param {string} id */ (id) => transcript.querySelector(`[data-run-anchor="${CSS.escape(id)}"]`);
  /** @param {string} id */
  const bookmarkKey = id => `howhow.reading.${id}`;

  function storeReadingPosition() {
    const current = getSession();
    if (!current || restoringPosition || !transcript.getClientRects().length) return;
    if (scroll.following()) { uiStorage.removeItem(bookmarkKey(current.id)); return; }
    const top = scroller.getBoundingClientRect().top;
    const anchors = [...transcript.querySelectorAll('[data-run-anchor]')];
    const anchor = anchors.findLast(node => node.getBoundingClientRect().top <= top + 24) ?? anchors[0];
    if (anchor instanceof HTMLElement) uiStorage.setItem(bookmarkKey(current.id), JSON.stringify({
      run: anchor.dataset.runAnchor, offset: top - anchor.getBoundingClientRect().top,
    }));
  }

  function saveReadingPosition() {
    if (restoringPosition) return;
    clearTimeout(readingTimer);
    readingTimer = setTimeout(storeReadingPosition, 120);
  }
  window.addEventListener('pagehide', storeReadingPosition);

  async function loadOlder(reading = true) {
    const current = getSession();
    if (loadingPage || !current?.history_offset) return false;
    const session = current.id;
    const generation = getGeneration();
    const before = current.history_offset;
    const operation = request(wire.session, `/api/sessions/${session}?turns=12&before=${before}`);
    loadingPage = operation;
    previousPage.disabled = true;
    try {
      const page = await operation;
      const current = getSession();
      if (generation !== getGeneration() || current?.id !== session || current.history_offset !== before) return false;
      const anchor = transcript.firstElementChild;
      const top = anchor?.getBoundingClientRect().top ?? 0;
      renderSnapshot({ ...current, history_offset: page.history_offset ?? 0, messages: [...page.messages, ...current.messages] });
      if (anchor?.isConnected && (reading || !scroll.following())) {
        scroll.restore(scroller.scrollTop + anchor.getBoundingClientRect().top - top);
      }
      return (page.history_offset ?? 0) < before;
    } catch (error) {
      notify(errorMessage(error));
      return false;
    } finally {
      if (loadingPage === operation) { loadingPage = undefined; previousPage.disabled = false; }
    }
  }

  /** @param {string} id */
  async function loadTurn(id) {
    const session = getSession()?.id;
    let anchor = turnAnchor(id);
    while (!anchor && getSession()?.id === session && getSession()?.history_offset) {
      if (!await loadOlder()) break;
      anchor = turnAnchor(id);
    }
    return getSession()?.id === session ? anchor : undefined;
  }
  return {
    loadOlder, loadTurn, saveReadingPosition,
    leave() {
      storeReadingPosition();
      clearTimeout(readingTimer);
    },
    clear() {
      storeReadingPosition();
      previousPage.hidden = true;
      previousPage.disabled = false;
      loadingPage = undefined;
      restoringPosition = false;
    },
    prepareSession() {
      loadingPage = undefined;
      previousPage.disabled = false;
      restoringPosition = true;
    },
    /** @param {Session} snapshot */
    update(snapshot) { previousPage.hidden = !snapshot.history_offset; },
    /** @param {Session} snapshot @param {number} generation */
    async restoreBookmark(snapshot, generation) {
      const bookmark = storedValue(uiStorage.getItem(bookmarkKey(snapshot.id)), shape({run:string,offset:number}));
      if (bookmark && snapshot.runs.some(run => run.id === bookmark.run) && Number.isFinite(bookmark.offset)) {
        const anchor = await loadTurn(bookmark.run);
        if (generation !== getGeneration()) return false;
        if (anchor) scroll.restore(scroller.scrollTop + anchor.getBoundingClientRect().top
          - scroller.getBoundingClientRect().top + bookmark.offset);
      }
      restoringPosition = false;
      return true;
    },
  };
}
