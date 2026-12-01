/**
 * @param {HTMLElement} scroller
 * @param {Element} content
 * @param {HTMLButtonElement} button
 */
export function createScrollController(scroller, content, button, onPosition = () => {}) {
  const transcript = scroller.querySelector('#chat-root');
  const motion = matchMedia('(prefers-reduced-motion: reduce)');
  const bottomThreshold = 25;
  let stickToBottom = true;
  /** @type {number | undefined} */
  let smoothDestination;
  let lastScrollTop = scroller.scrollTop;
  const maxScroll = () => Math.max(0, scroller.scrollHeight - scroller.clientHeight);

  function report() {
    button.hidden = stickToBottom;
    transcript?.toggleAttribute('data-chat-following-tail', stickToBottom);
    onPosition();
  }

  function readScrollPosition() {
    stickToBottom = Math.abs(maxScroll() - scroller.scrollTop) <= bottomThreshold;
  }

  /** @param {number} top */
  function instantScroll(top) {
    smoothDestination = undefined;
    scroller.scrollTo({ top, behavior: 'instant' });
    lastScrollTop = scroller.scrollTop;
  }

  /** @param {ScrollBehavior} behavior */
  function showBottom(behavior = 'instant') {
    const end = maxScroll();
    stickToBottom = true;
    if (behavior === 'instant' || motion.matches) {
      instantScroll(end);
    } else if (smoothDestination !== end) {
      smoothDestination = end;
      scroller.scrollTo({ top: end, behavior });
    }
    report();
  }

  /** @param {number} top */
  function inspectAt(top) {
    stickToBottom = false;
    instantScroll(top);
    report();
    return lastScrollTop;
  }

  for (const event of ['wheel', 'touchstart', 'pointerdown', 'keydown']) {
    scroller.addEventListener(event, () => {
      if (smoothDestination !== undefined) instantScroll(scroller.scrollTop);
    }, { passive: true });
  }

  scroller.addEventListener('scroll', () => {
    if (smoothDestination === undefined && Math.abs(scroller.scrollTop - lastScrollTop) > .5) readScrollPosition();
    lastScrollTop = scroller.scrollTop;
    report();
  }, { passive: true });

  scroller.addEventListener('scrollend', () => {
    if (smoothDestination === undefined) return;
    smoothDestination = undefined;
    readScrollPosition();
    report();
  });

  new ResizeObserver(() => {
    if (stickToBottom) showBottom(smoothDestination === undefined ? 'instant' : 'smooth');
  }).observe(content);
  button.addEventListener('click', () => showBottom('smooth'));

  return {
    changed(ownInput = false) { if (ownInput || stickToBottom) showBottom(); },
    /** @param {Element} node @param {number} oldTop */
    compensate(node, oldTop) {
      if (stickToBottom) showBottom();
      else instantScroll(scroller.scrollTop + node.getBoundingClientRect().top - oldTop);
    },
    reset() { showBottom(); },
    /** @param {number} top */
    restore(top) { inspectAt(top); },
    bottom: showBottom,
    following: () => stickToBottom,
    /** @param {Element} node */
    navigate(node) {
      const relativeTop = node.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
      return inspectAt(scroller.scrollTop + relativeTop - 24);
    },
  };
}
