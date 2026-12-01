import { element, requiredElement } from './dom.js';
import { iconButton, tip } from './popups.js';

/** @param {ReturnType<typeof import('./session-views.js').createSessionViews>} views */
export function createSessionPanel(views) {
  const body = requiredElement('#body');
  const composer = requiredElement('#composer-stack');
  const column = requiredElement('#timeline');
  const chat = requiredElement('.chat-frame');
  const panel = element('aside', 'howhow-session-panel');
  const probe = element('div', 'howhow-session-panel-probe');
  panel.id = 'session-panel';
  panel.ariaLabel = '会话信息';
  panel.hidden = true;
  probe.ariaHidden = 'true';
  body.append(probe, panel);
  const toggle = iconButton('flat-list-outline', '会话信息', 'button-button button-ghost button-sm howhow-session-panel-toggle');
  toggle.dataset.sessionPanelToggle = '';
  toggle.setAttribute('aria-controls', panel.id);
  requiredElement('.conversation-headerUtilities').prepend(toggle);
  const key = 'howhow.session-panel';
  let pinned = localStorage.getItem(key) !== 'closed';
  let overlay = false;
  /** @type {ReturnType<typeof views.info> | undefined} */
  let controller;
  /** @type {import('../types/contracts.js').Session | null | undefined} */
  let session;
  function layout() {
    const startSpace = column.getBoundingClientRect().left - body.getBoundingClientRect().left;
    const endSpace = body.clientWidth - startSpace - column.getBoundingClientRect().width;
    const docked = endSpace >= 348 || probe.getBoundingClientRect().width >= 1;
    const available = !!session?.messages.length && !chat.hidden;
    const open = available && (docked ? pinned : overlay);
    if (docked || !available) overlay = false;
    if (!open && panel.contains(document.activeElement)) toggle.focus({ preventScroll: true });
    panel.hidden = !open;
    panel.dataset.mode = docked ? 'docked' : 'overlay';
    if (docked) panel.style.setProperty('--howhow-session-panel-width', `${Math.max(348, endSpace) - 48}px`);
    body.toggleAttribute('data-session-panel-docked', open && docked);
    const availableHeight = composer.getBoundingClientRect().top - body.getBoundingClientRect().top - 24;
    panel.style.setProperty('--howhow-session-panel-max-height', `${Math.max(0, availableHeight)}px`);
    toggle.ariaDisabled = String(!available);
    toggle.ariaExpanded = String(open);
    tip(toggle, !available ? '切换到聊天查看会话信息' : open ? '隐藏会话信息' : '显示会话信息');
    if (!open) controller?.visible(false);
    if (open && session) {
      if (!controller) {
        controller = views.info(session);
        panel.replaceChildren(controller.root);
      }
      controller.update(session);
      controller.visible(true);
    }
  }
  toggle.addEventListener('click', () => {
    if (toggle.ariaDisabled === 'true') return;
    if (panel.dataset.mode === 'docked') {
      pinned = !pinned;
      localStorage.setItem(key, pinned ? 'open' : 'closed');
    } else overlay = !overlay;
    layout();
  });
  document.addEventListener('pointerdown', event => {
    if (overlay && event.target instanceof Element && !panel.contains(event.target) && !toggle.contains(event.target)
        && !event.target.closest('[data-menu-popup], dialog')) { overlay = false; layout(); }
  });
  window.addEventListener('keydown', event => {
    if (!overlay || event.key !== 'Escape' || event.defaultPrevented || event.isComposing
        || document.querySelector('dialog[open], [data-menu-popup]')) return;
    event.preventDefault();
    event.stopPropagation();
    overlay = false;
    layout();
  }, true);
  const size = new ResizeObserver(layout);
  for (const node of [body, probe, column, composer]) size.observe(node);
  new MutationObserver(layout).observe(chat, { attributes: true, attributeFilter: ['hidden'] });
  requiredElement('#scroller').addEventListener('scroll', layout, { passive: true });
  return {
    /** @param {import('../types/contracts.js').Session | null} next */
    update(next) {
      if (session?.id !== next?.id) { controller?.dispose(); controller = undefined; overlay = false; panel.replaceChildren(); }
      session = next;
      layout();
    },
    toggle: () => toggle.click(),
    dismissOverlay() { overlay = false; layout(); },
  };
}
