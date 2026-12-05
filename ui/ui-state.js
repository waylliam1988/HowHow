import { array, count, shape, storedValue } from './validation.js';

const entryValue = shape({ used: count, bytes: count });
/** @param {unknown} value @returns {value is [string, { used: number, bytes: number }]} */
function isEntry(value) {
  return Array.isArray(value) && value.length === 2 && typeof value[0] === 'string' && entryValue(value[1]);
}
// Disposable UI preferences only. Drafts, pending submissions, pickers and themes are never evicted.
const indexKey = 'howhow.ui-state.index';
const maxEntries = 1024;
const maxBytes = 512 * 1024;
const prefixes = [
  'howhow.disclosure.', 'howhow.read.', 'howhow.turn.',
  'howhow.diff.', 'howhow.review.', 'howhow.rightbar.', 'howhow.seen.',
  'howhow.file-target.', 'howhow.file-location.', 'howhow.views', 'howhow.file-auto.',
  'howhow.file-navigator.',
  'howhow.reading.',
  'howhow.command-tab.',
];
/** @type {Map<string, { used: number, bytes: number }>} */
const entries = new Map([]);
let loaded = false;
/** @type {number | undefined} */
let timer;

function load() {
  if (loaded) return;
  loaded = true;
  try {
    const saved = storedValue(localStorage.getItem(indexKey), array(isEntry)) ?? [];
    for (const [key, item] of saved) {
      if (prefixes.some(prefix => key.startsWith(prefix))) entries.set(key, item);
    }
  } catch { /* Optional browser storage. */ }
  // Adopt previous UI keys once. Never enumerate/evict user drafts as UI state.
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i);
      if (key && prefixes.some(prefix => key.startsWith(prefix)) && !entries.has(key)) {
        const value = localStorage.getItem(key);
        entries.set(key, { used: 0, bytes: (key.length + (value?.length ?? 0)) * 2 });
      }
    }
  } catch { /* Optional browser storage. */ }
  trim();
}

function trim() {
  let bytes = [...entries.values()].reduce((total, item) => total + item.bytes, 0);
  for (const [key, item] of [...entries].sort((a, b) => a[1].used - b[1].used)) {
    if (entries.size <= maxEntries && bytes <= maxBytes) break;
    try { localStorage.removeItem(key); } catch { /* Keep in-memory eviction bounded. */ }
    entries.delete(key);
    bytes -= item.bytes;
  }
}

function flush() {
  clearTimeout(timer);
  timer = setTimeout(() => {
    try { localStorage.setItem(indexKey, JSON.stringify([...entries])); }
    catch { /* Preference persistence is expendable. */ }
  }, 500);
}

export const uiStorage = {
  /** @param {string} key */
  removeItem(key) {
    load();
    try { localStorage.removeItem(key);entries.delete(key);flush();return true; }
    catch { return false; }
  },
  /** @param {string} key */
  getItem(key) {
    load();
    try {
      const value = localStorage.getItem(key);
      const item = entries.get(key);
      if (item && Date.now() - item.used > 60000) { item.used = Date.now(); flush(); }
      return value;
    } catch { return null; }
  },
  /** @param {string} key @param {string} value */
  setItem(key, value) {
    load();
    value = String(value);
    const bytes = (key.length + value.length) * 2;
    if (bytes > maxBytes) return false;
    try {
      if (localStorage.getItem(key) === value) return true;
      entries.delete(key);
      entries.set(key, { used: Date.now(), bytes });
      trim();
      localStorage.setItem(key, value);
      flush();
      return true;
    } catch {
      for (const old of [...entries.keys()]) {
        try { localStorage.removeItem(old); } catch { /* Remain quiet. */ }
        entries.delete(old);
        if (old === key) break;
      }
      try {
        localStorage.setItem(key, value);
        entries.set(key, { used: Date.now(), bytes });
        flush();
        return true;
      } catch { return false; }
    }
  },
};
