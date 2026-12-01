/** @typedef {{id:string,index:number,anchor:Element|undefined,busy:boolean,prompt:string,response:string}} TurnMark */
import { element } from './dom.js';

const pitch = 10;
const inset = 6;
const fade = 24;

// Keep only the visible marks and a small buffer in the DOM.
/**
 * @param {Element} scroller
 * @param {HTMLElement} host
 * @param {{navigate:(node:Element)=>number,following:()=>boolean,loadTurn:(id:string)=>Promise<Element|null|undefined>}} options
 */
export function createTurnNavigation(scroller, host, { navigate, following, loadTurn }) {
  const slot = element('div', 'rail-slot');
  const nav = element('nav', 'rail-frame');
  nav.ariaLabel = '轮次导航';
  const viewport = element('div', 'rail-scroller');
  const marks = element('div', 'rail-marks');
  const preview = element('div', 'rail-preview');
  preview.role = 'tooltip';
  preview.id = 'turn-navigation-preview';
  preview.hidden = true;
  const prompt = element('div', 'rail-previewPrompt');
  const response = element('div', 'rail-previewResponse');
  preview.append(prompt, response);
  viewport.append(marks);
  nav.append(viewport, preview);
  slot.append(nav);
  host.closest('.chat-frame')?.prepend(slot);

  /** @type {string | undefined} */
  let sessionId;
  /** @type {TurnMark[]} */
  let items = [];
  /** @type {Map<string,TurnMark>} */ let byId = new Map([]);
  /** @type {string | undefined} */
  let active;
  /** @type {{id:string,top:number} | undefined} */
  let landing;
  /** @type {string | undefined} */
  let previewed;
  let hovering = false;
  /** @type {string | undefined} */
  let follow;
  /** @type {number | undefined} */
  let frame;
  /** @type {Map<string,HTMLButtonElement>} */
  const buttons = new Map([]);
  const center = /** @param {number} index */ (index) => index * pitch + inset;

  function drawPreview() {
    const item = previewed ? byId.get(previewed) : undefined;
    const position = item ? center(item.index) - viewport.scrollTop : -1;
    const visible = item && position >= 0 && position < viewport.clientHeight;
    preview.hidden = !visible;
    for (const [id, button] of buttons) {
      const described = visible && id === previewed;
      button.classList.toggle('rail-markPreview', !!described);
      if (described) button.setAttribute('aria-describedby', preview.id);
      else button.removeAttribute('aria-describedby');
    }
    if (!visible || !item) return;
    prompt.textContent = item.prompt || `第 ${item.index + 1} 轮`;
    response.textContent = item.response;
    response.hidden = !item.response;
    preview.style.setProperty('--turn-preview-center', `${position}px`);
  }

  /** @param {string} [id] */
  function showPreview(id) {
    previewed = id;
    drawPreview();
  }

  function draw() {
    const height = viewport.clientHeight;
    const top = viewport.scrollTop;
    const start = Math.max(0, Math.floor(top / pitch) - 3);
    const end = Math.min(items.length, Math.ceil((top + height) / pitch) + 3);
    const visible = items.slice(start, end);
    const focused = byId.get(document.activeElement?.getAttribute('data-run') ?? '');
    if (focused && (focused.index < start || focused.index >= end)) visible.push(focused);
    const keep = new Set(visible.map(item => item.id));
    for (const [id, button] of buttons) {
      if (keep.has(id)) continue;
      button.remove();
      buttons.delete(id);
    }
    visible.sort((a, b) => a.index - b.index);
    for (const [position, item] of visible.entries()) {
      const { id, index, busy } = item;
      let button = buttons.get(id);
      if (!button) {
        button = element('button', 'rail-mark');
        button.type = 'button';
        button.dataset.run = id;
        button.addEventListener('click', async () => {
          const session = sessionId;
          const anchor = byId.get(id)?.anchor ?? await loadTurn(id);
          if (session !== sessionId || !anchor) return;
          landing = { id, top: navigate(anchor) };
          reading();
        });
        button.addEventListener('pointermove', () => showPreview(id));
        button.addEventListener('focus', () => showPreview(id));
        buttons.set(id, button);
      }
      if (marks.children[position] !== button) marks.insertBefore(button, marks.children[position] ?? null);
      button.style.transform = `translateY(${center(index) - pitch / 2}px)`;
      button.ariaLabel = `跳转到第 ${index + 1} 轮`;
      button.classList.toggle('rail-markBusy', busy);
      button.classList.toggle('rail-markActive', id === active);
      if (id === active) button.setAttribute('aria-current', 'true');
      else button.removeAttribute('aria-current');
    }
    viewport.classList.toggle('rail-fadeTop', top > 1);
    viewport.classList.toggle('rail-fadeBottom', top + height < marks.offsetHeight - 1);
    drawPreview();
  }

  function activeAtScrollPosition() {
    const position = scroller.scrollTop;
    if (following()) {
      landing = undefined;
      return items.at(-1)?.id;
    }
    if (landing && Math.abs(landing.top - position) < 1) return landing.id;
    landing = undefined;

    const line = scroller.getBoundingClientRect().top + Math.min(96, scroller.clientHeight * 0.2);
    const loaded = items.flatMap(item => item.anchor ? [{id:item.id,anchor:item.anchor}] : []);
    let low = 0;
    let high = loaded.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if ((loaded[middle]?.anchor.getBoundingClientRect().top ?? Infinity) <= line) low = middle + 1;
      else high = middle;
    }
    return loaded[Math.max(0, low - 1)]?.id;
  }

  function reading() {
    if (frame !== undefined) return;
    frame = requestAnimationFrame(() => {
      frame = undefined;
      const height = viewport.clientHeight;
      if (!height) {
        hovering = false;
        previewed = undefined;
        follow = undefined;
        preview.hidden = true;
        return;
      }
      active = activeAtScrollPosition();
      const stamp = `${active}:${items.length}:${height}`;
      if (!hovering && follow !== stamp) {
        follow = stamp;
        const item = active ? byId.get(active) : undefined;
        const y = item ? center(item.index) : 0;
        if (item && (y < viewport.scrollTop + fade || y > viewport.scrollTop + height - fade)) {
          viewport.scrollTop = y - height / 2;
        }
      }
      draw();
    });
  }

  viewport.addEventListener('scroll', draw, { passive: true });
  viewport.addEventListener('wheel', event => event.stopPropagation(), { passive: true });
  nav.addEventListener('pointerenter', () => { hovering = true; });
  nav.addEventListener('pointerleave', () => { hovering = false; showPreview(undefined); });
  nav.addEventListener('focusout', event => {
    if (!(event.relatedTarget instanceof Node && nav.contains(event.relatedTarget))) showPreview(undefined);
  });
  viewport.addEventListener('keydown', event => {
    const item = byId.get(event.target instanceof Element ? event.target.getAttribute('data-run') ?? '' : '');
    if (!item) return;
    /** @type {Record<string,number>} */
    const targets = { ArrowUp: item.index - 1, ArrowDown: item.index + 1, Home: 0, End: items.length - 1 };
    const index = targets[event.key];
    if (index === undefined) return;
    event.preventDefault();
    const next = items[Math.max(0, Math.min(items.length - 1, index))];
    if (!next) return;
    viewport.scrollTop = center(next.index) - viewport.clientHeight / 2;
    draw();
    buttons.get(next.id)?.focus({ preventScroll: true });
  });
  scroller.addEventListener('scroll', reading, { passive: true });
  const resize = new ResizeObserver(reading);
  resize.observe(scroller);
  resize.observe(host);
  resize.observe(viewport);

  return { refresh: reading,
    /** @param {import('../types/contracts.js').Session | null} snapshot */
    update(snapshot) {
    if (sessionId !== snapshot?.id) {
      sessionId = snapshot?.id;
      active = landing = previewed = follow = undefined;
      hovering = false;
      viewport.scrollTop = 0;
    }
    const anchors = new Map([...host.querySelectorAll('[data-run-anchor]')].map(node => [node.getAttribute('data-run-anchor'), node]));
    items = (snapshot?.runs ?? []).map((run, index) => ({
      index,
      id: run.id, anchor: anchors.get(run.id), busy: run.state.kind !== 'finished',
      prompt: '', response: '', ...snapshot?.turn_outline?.[run.id],
    }));
    byId = new Map(items.map(item => [item.id, item]));
    for (const message of snapshot?.messages ?? []) {
      const item = byId.get(message.run_id);
      if (!item) continue;
      if (message.role === 'user' && !message.delivery) {
        item.prompt = message.blocks.map(block => 'text' in block ? block.text : '').join('').slice(0, 512);
      } else if (message.role === 'assistant' && message.finish_reason === 'stop') {
        item.response = message.blocks.map(block => block.kind === 'text' ? block.text : '').join('').slice(0, 512);
      }
    }
    slot.hidden = items.length < 2;
    marks.style.height = `${items.length * pitch + 2 * inset - pitch}px`;
    reading();
  } };
}
