import { element } from './dom.js';

const estimatedHeight = 34;
const overscan = 280;

/** @param {HTMLElement} scroller @param {HTMLElement} list */
export function virtualTrajectory(scroller, list) {
  const before = element('div','howhow-trace-space');
  const after = element('div','howhow-trace-space');
  before.ariaHidden = after.ariaHidden = 'true';
  /** @type {HTMLElement[]} */ let items = [];
  /** @type {HTMLElement[]} */ let mounted = [];
  /** @type {WeakMap<HTMLElement,number>} */ const heights = new WeakMap();
  let frame = 0;
  /** @param {HTMLElement} item */
  const height = item => heights.get(item) ?? estimatedHeight;
  const top = () => scroller.scrollTop + list.getBoundingClientRect().top - scroller.getBoundingClientRect().top;

  const observer = new ResizeObserver(entries => {
    const tracked = anchor();
    const atTail = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 30;
    let changed = false;
    for (const entry of entries) {
      if (!(entry.target instanceof HTMLElement) || !mounted.includes(entry.target)) continue;
      const measured = entry.borderBoxSize[0]?.blockSize ?? entry.target.offsetHeight;
      if (measured && measured !== height(entry.target)) {
        heights.set(entry.target, measured);
        changed = true;
      }
    }
    if (!changed) return;
    draw();
    if (atTail) scroller.scrollTop = scroller.scrollHeight;
    else if (tracked && !tracked.item.isConnected) restore(tracked.item, tracked.top);
  });

  function draw() {
    const localTop = scroller.scrollTop - top();
    const endY = localTop + scroller.clientHeight + overscan;
    let first = 0;
    let offset = 0;
    while (items.length > 30 && first < items.length && offset + height(items[first] ?? before) < localTop - overscan) {
      offset += height(items[first] ?? before);
      first++;
    }
    let last = first;
    let used = offset;
    while (last < items.length && (items.length <= 30 || used <= endY || last === first)) {
      used += height(items[last] ?? after);
      last++;
    }
    const slice = items.slice(first, last);
    const trailing = items.slice(last).reduce((sum, item) => sum + height(item), 0);
    before.style.height = offset + 'px';
    after.style.height = trailing + 'px';
    const wanted = new Set(slice);
    for (const item of mounted) if (!wanted.has(item)) {
      observer.unobserve(item);
      item.remove();
    }
    const prior = new Set(mounted);
    const children = [before, ...slice, after];
    children.forEach((item, index) => {
      if (list.children[index] !== item) list.insertBefore(item, list.children[index] ?? null);
      if (item !== before && item !== after && !prior.has(item)) observer.observe(item);
    });
    mounted = slice;
    list.dataset.recordCount = String(items.filter(item => item.dataset.requestId).length);
  }

  function anchor() {
    const border = scroller.getBoundingClientRect().top;
    const item = mounted.find(item => item.getBoundingClientRect().bottom > border);
    return item ? { item, top: item.getBoundingClientRect().top } : undefined;
  }

  /** @param {HTMLElement} item @param {number} position */
  function restore(item, position) {
    const index = items.indexOf(item);
    if (index === -1) return;
    if (item.isConnected) scroller.scrollTop += item.getBoundingClientRect().top - position;
    else scroller.scrollTop = top() + items.slice(0,index).reduce((sum,row)=>sum + height(row), 0)
      + scroller.getBoundingClientRect().top - position;
    draw();
  }

  scroller.addEventListener('scroll', () => {
    if (frame || !list.getClientRects().length) return;
    frame = requestAnimationFrame(() => { frame = 0; draw(); });
  }, { passive:true });

  return {
    /** @param {HTMLElement[]} next */
    update(next) { items = next; draw(); },
    anchor, restore,
    /** @param {HTMLElement} item */
    reveal(item) {
      restore(item, scroller.getBoundingClientRect().top + 170);
    },
  };
}
