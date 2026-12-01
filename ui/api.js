import * as contracts from './contracts.js';
import { checked } from './validation.js';
import { mergeSessionPatch } from './session-stream.js';

/** @template T @typedef {import('./validation.js').Guard<T>} Guard */
/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').SessionList} SessionList */
/** @typedef {'offline' | 'disconnected' | 'connecting' | 'refresh-required' | 'connected'} ConnectionState */
/** @typedef {import('../types/contracts.js').JsonValue} JsonValue */
/** @typedef {{ method?: 'GET' | 'POST' | 'PUT'; body?: JsonValue; signal?: AbortSignal | undefined }} RequestOptions */

function operatorToken() {
  const meta = document.querySelector('meta[name="howhow-operator-token"]');
  if (!(meta instanceof HTMLMetaElement)) throw new Error('页面缺少操作令牌。');
  return meta.content;
}

export class HttpError extends Error {
  /** @param {number} status @param {string} message @param {string} [code] @param {unknown} [details] */
  constructor(status, message, code, details) {
    super(message);
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

/** @param {unknown} error */
export const httpStatus = error => error instanceof HttpError ? error.status : undefined;
/** @param {unknown} error */
export const httpCode = error => error instanceof HttpError ? error.code : undefined;

/** @param {Response} response @param {unknown} [data] @param {string} [detail] */
function responseError(response, data, detail) {
  if (contracts.errorEnvelope(data)) {
    const error = data.error;
    if (typeof error === 'string') return new HttpError(response.status, error);
    return new HttpError(response.status, error.message, error.code, error.details);
  }
  const message = [`HTTP ${response.status}`, detail].filter(Boolean).join(' · ');
  return new HttpError(response.status, message);
}

/** @param {string} path @param {RequestOptions} options */
function fetchApi(path, { method = 'GET', body, signal }) {
  const headers = { 'X-HowHow-Token': operatorToken() };
  return fetch(path, {
    method, cache: 'no-store', ...(signal ? { signal } : {}),
    ...(body === undefined ? { headers } : {
      body: JSON.stringify(body), headers: { ...headers, 'Content-Type': 'application/json' },
    }),
  });
}

/** @param {string} path @param {RequestOptions} [options] */
export async function requestResource(path, options = {}) {
  const response = await fetchApi(path, options);
  if (!response.ok) {
    /** @type {unknown} */
    let data;
    try { data = await response.json(); } catch { /* Report the HTTP status below. */ }
    throw responseError(response, data);
  }
  return response;
}

/** @template T @param {Guard<T>} guard @param {string} path @param {RequestOptions} [options] */
export async function request(guard, path, options = {}) {
  const response = await fetchApi(path, options);
  const raw = await response.text();
  /** @type {unknown} */
  let data;
  try { data = JSON.parse(raw); } catch {
    throw responseError(response, undefined, raw.trim().slice(0, 400) || response.statusText);
  }
  if (!response.ok) throw responseError(response, data);
  return checked(guard, data, path);
}

// Reconnection loads a fresh snapshot. No persistent event replay or sequence ledger.
/** @param {string} sessionId @param {(value: Session) => void} onSnapshot
 * @param {(state: ConnectionState) => void} onState @param {number} [offset] */
export function subscribe(sessionId, onSnapshot, onState, offset) {
  const query = new URLSearchParams({ command_deltas: 'true' });
  if (offset !== undefined) query.set('from', String(offset));
  return subscribeAt(`/api/sessions/${sessionId}/events?${query}`, contracts.session, onSnapshot, onState, mergeSessionPatch);
}

/** @param {(value: SessionList) => void} onSnapshot @param {(state: ConnectionState) => void} [onState] */
export function subscribeSessions(onSnapshot, onState = () => {}) {
  return subscribeAt('/api/sessions/events', contracts.sessionList, onSnapshot, onState);
}

/** @template T @param {string} path @param {Guard<T>} guard @param {(value: T) => void} onSnapshot
 * @param {(state: ConnectionState) => void} onState @param {(snapshot: T | undefined, value: unknown) => T} [applyPatch] */
function subscribeAt(path, guard, onSnapshot, onState, applyPatch) {
  const controller = new AbortController();
  const signal = controller.signal;
  /** @type {AbortController | undefined} */
  let attempt;
  let retry = 0;
  /** @type {(() => void) | undefined} */
  let wake;
  /** @type {ConnectionState | undefined} */
  let state;
  /** @param {ConnectionState} next */
  function transition(next) {
    if (state === next || signal.aborted) return;
    state = next;
    onState(state);
  }

  function restart() {
    retry = 0;
    attempt?.abort();
    wake?.();
  }
  /** @param {number} [delay] @returns {Promise<void>} */
  function pause(delay) {
    return new Promise(resolve => {
      const timer = delay === undefined ? undefined : setTimeout(finish, delay);
      function finish() {
        clearTimeout(timer);
        wake = undefined;
        resolve();
      }
      wake = finish;
    });
  }
  const online = () => restart();
  const offline = () => { transition('offline'); restart(); };
  window.addEventListener('online', online, { signal });
  window.addEventListener('offline', offline, { signal });
  signal.addEventListener('abort', () => { attempt?.abort(); wake?.(); }, { once: true });

  async function connect() {
    while (!signal.aborted) {
      if (!navigator.onLine) {
        transition('offline');
        await pause();
        continue;
      }
      if (state === 'offline' || state === 'disconnected') transition('connecting');
      const connection = new AbortController();
      attempt = connection;
      const attemptSignal = connection.signal;
      let timedOut = false;
      const deadline = setTimeout(() => { timedOut = true; connection.abort(); }, 15_000);
      /** @type {ReadableStreamDefaultReader<Uint8Array> | undefined} */
      let reader;
      /** @type {T | undefined} */
      let snapshot;
      try {
        const response = await fetch(path, {
          headers: { 'X-HowHow-Token': operatorToken() }, signal: attemptSignal, cache: 'no-store',
        });
        if (response.status === 401) {
          transition('refresh-required');
          return;
        }
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        if (!response.body) throw new Error('事件流缺少响应正文。');
        reader = response.body.getReader();
        const decoder = new TextDecoder();
        let pending = '';
        while (!attemptSignal.aborted) {
          const { value, done } = await reader.read();
          if (done) break;
          pending += decoder.decode(value, { stream: true });
          /** @type {RegExpExecArray | null} */
          let boundary;
          while ((boundary = /\r?\n\r?\n/.exec(pending)) && !attemptSignal.aborted) {
            const event = pending.slice(0, boundary.index);
            pending = pending.slice(boundary.index + boundary[0].length);
            const lines = event.split(/\r?\n/);
            if (lines.includes('event: snapshot') || lines.includes('event: patch')) {
              const data = lines.filter(line => line.startsWith('data:')).map(line => line.slice(5).trimStart()).join('\n');
              if (!attemptSignal.aborted) {
                const value = JSON.parse(data);
                if (lines.includes('event: patch')) {
                  if (!applyPatch) throw new Error('此事件流不接受增量更新。');
                  snapshot = applyPatch(snapshot, value);
                } else {
                  snapshot = checked(guard, value, '事件流快照');
                }
                onSnapshot(snapshot);
                clearTimeout(deadline);
                retry = 0;
                transition('connected');
              }
            }
          }
        }
      } catch {
        // The next stream starts with a fresh snapshot.
      } finally {
        clearTimeout(deadline);
        attempt = undefined;
        if (reader) void reader.cancel().catch(() => {});
      }
      if (signal.aborted) return;
      if (attemptSignal.aborted && !timedOut) continue;
      transition('disconnected');
      const maximum = Math.min(10_000, 500 * 2 ** retry);
      retry = Math.min(5, retry + 1);
      await pause(maximum * (.5 + Math.random() / 2));
    }
  }
  void connect();
  return Object.assign(() => controller.abort(), { reconnect: () => restart() });
}
