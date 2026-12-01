/** @typedef {{ viewport: number, drawer: boolean, collapsed: boolean, drawerOpen: boolean,
 * fullscreen: boolean, rightShown: boolean, rightWidth: number, sidebarWidth: number }} Geometry */
/** @typedef {{kind: 'collapsed'} | {kind: 'expanded', mode: 'push' | 'fullscreen'}} Presentation */
import { focusWithoutRing, icon, requiredElement } from './dom.js';
import { tip } from './popups.js';
import { matchesShortcut } from './preferences.js';

const drawerBreakpoint = 768;
const railBreakpoint = 1024;
const defaultSidebarWidth = 280;
const railWidth = 56;
const conversationMinimum = 400;
const rightMinimum = 300;
const defaultRightRatio = .45;
const maxRightRatio = .7;

/** @param {number} value @param {number} low @param {number} high */
function clampPixels(value, low, high) {
  return Math.min(high, Math.max(low, Math.round(value)));
}

/** @param {HTMLElement} scope */
function tabStops(scope) {
  return Array.from(scope.querySelectorAll('button, [href], input, select, textarea, [tabindex]'))
    .filter(node => node instanceof HTMLElement)
    .filter(node => node.tabIndex >= 0 && !node.matches(':disabled')
      && !node.closest('[inert], [hidden]') && node.checkVisibility({ visibilityProperty: true }));
}

/** @param {number} width */
function frameMode(width) {
  if (width < drawerBreakpoint) return 'drawer';
  if (width < railBreakpoint) return 'rail';
  return 'desktop';
}

/** @param {{onChange: (geometry: Geometry) => void, onRightUnavailable: () => void}} options */
export function createLayout({ onChange, onRightUnavailable }) {
  const frame = requiredElement('#app-frame');
  const history = requiredElement('#history');
  const sidebarColumn = requiredElement('#history-column');
  const drawerToggle = requiredElement('#toggle-history', HTMLButtonElement);
  const sidebarToggle = requiredElement('#collapse-history', HTMLButtonElement);
  const leftHandle = requiredElement('#sidebar-resize');
  const rightHandle = requiredElement('#rightbar-resize');
  const drawerMask = requiredElement('#sidebar-mask');
  const leading = requiredElement('#leading-seat');
  const awayFromDrawer = [requiredElement('#center-column'), requiredElement('#right-column'), leading];
  const motion = matchMedia('(prefers-reduced-motion: reduce)');

  let viewport = frame.clientWidth || innerWidth;
  let desktopSidebarOpen = true;
  let narrowSidebarOpen = false;
  let sidebarWidth = defaultSidebarWidth;
  /** @type {number | undefined} */
  let panelWidth;
  /** @type {Presentation} */
  let panel = { kind: 'collapsed' };
  /** @type {Geometry | undefined} */
  let current;
  let mediaTimer = 0;
  let columnTimer = 0;
  let sidebarContentExpanded = true;
  let railCanAnimate = false;
  let panelInstant = false;

  /** @param {Geometry} geometry */
  function paintHistory(geometry) {
    const showList = geometry.drawer || !geometry.collapsed;
    sidebarContentExpanded = showList;
    history.classList.toggle('sidebar-collapsed', !showList);
    history.classList.toggle('sidebar-railIn', !showList && railCanAnimate);
    history.classList.remove('sidebar-fading');
    history.style.width = showList ? geometry.sidebarWidth + 'px' : '';
    requiredElement('#sessions').hidden = !showList;
    requiredElement('.sidebar-newSessionLabel').hidden = !showList;
    const shortcut = document.querySelector('.sidebar-newSessionShortcut');
    if (shortcut instanceof HTMLElement) shortcut.hidden = !showList;
    const newChat = icon(showList ? 'new-chat-medium' : 'new-chat-outline', showList ? 14 : 18);
    document.querySelector('.sidebar-newSessionContent > svg')?.replaceWith(newChat);
    sidebarToggle.replaceChildren(icon('panel-left-outline', showList ? 16 : 18));
    for (const setting of history.querySelectorAll('.sidebar-footArea .preferences-trigger')) {
      setting.classList.toggle('preferences-rail', !showList);
    }
    history.querySelector('.preferences-triggerRow')?.classList.toggle('preferences-railRow', !showList);
    onChange(geometry);
  }

  function clearColumnAnimation() {
    clearTimeout(columnTimer);
    delete frame.dataset.animating;
  }

  /** @param {Geometry} next @param {Geometry | undefined} before */
  function restoreSidebarFocus(next, before) {
    const active = document.activeElement;
    if (next.drawerOpen && !before?.drawerOpen) {
      if (!document.querySelector('dialog[open]')) focusWithoutRing(sidebarToggle);
    } else if (before && next.drawer && next.collapsed && history.contains(active)) {
      focusWithoutRing(drawerToggle);
    } else if (!next.drawer && next.collapsed && active && history.contains(active) && !sidebarToggle.contains(active)) {
      focusWithoutRing(sidebarToggle);
    }
  }

  function render(animate = false) {
    const mode = frameMode(viewport);
    const drawer = mode === 'drawer';
    const collapsed = !(mode === 'desktop' ? desktopSidebarOpen : narrowSidebarOpen);
    const drawerOpen = drawer && !collapsed;
    const rightShown = panel.kind === 'expanded';
    const fullscreen = panel.kind === 'expanded' && (drawer || panel.mode === 'fullscreen');
    const leftTrack = drawer ? 0 : collapsed ? railWidth : sidebarWidth;
    const reservedLeft = !rightShown && mode === 'rail' ? railWidth : leftTrack;
    const target = clampPixels(panelWidth ?? viewport * defaultRightRatio, rightMinimum, viewport * maxRightRatio);
    const available = viewport - reservedLeft - conversationMinimum;
    const rightWidth = available < rightMinimum ? 0 : Math.min(target, available);
    if (rightShown && !fullscreen && !rightWidth) {
      onRightUnavailable();
      return;
    }

    const pushes = rightShown && !drawer && rightWidth > 0;
    const drawerWidth = Math.min(sidebarWidth, Math.max(0, viewport - 48));
    const before = current;
    const next = { viewport, drawer, collapsed, drawerOpen, fullscreen, rightShown, rightWidth,
      sidebarWidth: drawer ? drawerWidth : leftTrack };
    current = next;

    const sameViewport = before?.viewport === viewport;
    const sidebarTransition = before?.collapsed !== collapsed;
    const rightTransition = !!before?.rightShown && !before?.drawer;
    if (animate && !motion.matches && sameViewport && (sidebarTransition || rightTransition !== (rightShown && !drawer))) {
      clearColumnAnimation();
      frame.dataset.animating = '';
      columnTimer = window.setTimeout(clearColumnAnimation, 600);
    } else if (!sameViewport || motion.matches) clearColumnAnimation();

    frame.style.gridTemplateColumns = leftTrack + 'px minmax('
      + (pushes ? conversationMinimum : 0) + 'px, 1fr) minmax(0px, ' + (pushes ? target : 0) + 'px)';
    frame.toggleAttribute('data-sidebar-collapsed', collapsed);
    frame.toggleAttribute('data-sidebar-drawer', drawer);
    frame.toggleAttribute('data-rightbar-collapsed', !pushes);
    frame.toggleAttribute('data-rightbar-fullscreen', fullscreen);
    frame.toggleAttribute('data-rightbar-instant', panelInstant);
    frame.toggleAttribute('data-sidebar-instant', drawer && collapsed && !!before?.collapsed);
    sidebarColumn.style.width = drawer ? drawerWidth + 'px' : '';
    sidebarColumn.inert = drawer && collapsed;
    awayFromDrawer.forEach(region => { region.inert = drawerOpen; });
    drawerMask.hidden = leading.hidden = !drawer;
    history.ariaLabel = '聊天历史';
    if (drawer) {
      history.role = 'dialog';
      history.ariaModal = String(drawerOpen);
      history.tabIndex = -1;
    } else {
      for (const attribute of ['role', 'aria-modal', 'tabindex']) history.removeAttribute(attribute);
    }
    sidebarToggle.ariaLabel = collapsed ? '展开聊天历史' : '收起聊天历史';
    tip(sidebarToggle, sidebarToggle.ariaLabel, 'Ctrl+B', 'right');

    leftHandle.hidden = drawer || collapsed;
    leftHandle.style.left = leftTrack + 'px';
    rightHandle.hidden = !rightShown || fullscreen || !rightWidth;
    rightHandle.style.left = viewport - rightWidth + 'px';

    clearTimeout(mediaTimer);
    if (!collapsed || drawer) railCanAnimate = !collapsed;
    if (collapsed && !drawer && sidebarContentExpanded && animate && !motion.matches) {
      history.style.width = (before?.sidebarWidth ?? defaultSidebarWidth) + 'px';
      history.classList.add('sidebar-fading');
      mediaTimer = window.setTimeout(() => paintHistory(next), 150);
    } else {
      paintHistory(next);
    }
    restoreSidebarFocus(next, before);
  }

  function toggleSidebar() {
    panelInstant = false;
    if (frameMode(viewport) === 'desktop') {
      desktopSidebarOpen = !desktopSidebarOpen;
      sidebarWidth = defaultSidebarWidth;
    } else {
      narrowSidebarOpen = !narrowSidebarOpen;
    }
    render(true);
  }

  function closeDrawer(returnFocus = true) {
    if (!current?.drawerOpen) return;
    narrowSidebarOpen = false;
    render(true);
    if (returnFocus && !document.querySelector('dialog[open]')) focusWithoutRing(drawerToggle);
  }

  sidebarToggle.addEventListener('click', toggleSidebar);
  drawerToggle.addEventListener('click', toggleSidebar);
  drawerMask.addEventListener('click', () => closeDrawer());
  frame.addEventListener('transitionend', event => {
    if (event.target === frame && event.propertyName === 'grid-template-columns') clearColumnAnimation();
  });

  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || document.querySelector('dialog[open], [data-menu-popup]')) return;
    if (current?.drawerOpen && event.key === 'Escape' && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) closeDrawer();
      return;
    }

    if (current?.drawerOpen && event.key === 'Tab') {
      const buttons = tabStops(history);
      const active = buttons.findIndex(node => node === document.activeElement);
      const boundary = event.shiftKey ? active <= 0 : active === -1 || active === buttons.length - 1;
      if (boundary) {
        event.preventDefault();
        (event.shiftKey ? buttons.at(-1) : buttons[0])?.focus();
      }
    }

    if (matchesShortcut(event, 'sidebar', 'Ctrl+B')) {
      event.preventDefault();
      if (!event.repeat) toggleSidebar();
    }
  });

  document.addEventListener('focusin', event => {
    if (!current?.drawerOpen || !(event.target instanceof Element) || history.contains(event.target)) return;
    if (event.target.closest('dialog[open], [data-menu-popup], [data-hover-card]') || document.querySelector('dialog[open]')) return;
    focusWithoutRing(sidebarToggle);
  });

  /** @type {HTMLElement | undefined} */
  let activeHandle;

  /** @param {HTMLElement} handle @param {(geometry: Geometry) => number} widthOf @param {(width:number, delta:number) => void} resize */
  function resizeOnDrag(handle, widthOf, resize) {
    /** @type {{pointer: number, start: number, width: number} | undefined} */
    let origin;
    let pending = 0;

    /** @param {number} x */
    function update(x) {
      if (!origin) return;
      panelInstant = false;
      resize(origin.width, x - origin.start);
      render();
    }

    function end() {
      if (!origin) return;
      const pointer = origin.pointer;
      origin = activeHandle = undefined;
      cancelAnimationFrame(pending);
      if (handle.hasPointerCapture(pointer)) handle.releasePointerCapture(pointer);
      delete frame.dataset.dragging;
      delete handle.dataset.dragging;
    }

    handle.addEventListener('pointerdown', event => {
      if (event.button !== 0 || activeHandle || !current) return;
      event.preventDefault();
      handle.setPointerCapture(event.pointerId);
      activeHandle = handle;
      origin = { pointer: event.pointerId, start: event.clientX, width: widthOf(current) };
      frame.dataset.dragging = handle.dataset.dragging = '';
    });

    handle.addEventListener('pointermove', event => {
      if (origin?.pointer !== event.pointerId) return;
      cancelAnimationFrame(pending);
      pending = requestAnimationFrame(() => update(event.clientX));
    });

    handle.addEventListener('pointerup', event => {
      if (origin?.pointer !== event.pointerId) return;
      update(event.clientX);
      end();
    });

    handle.addEventListener('pointercancel', end);
    handle.addEventListener('lostpointercapture', end);
  }

  resizeOnDrag(leftHandle, geometry => geometry.sidebarWidth, (width, delta) => {
    desktopSidebarOpen = true;
    sidebarWidth = clampPixels(width + delta, 264, 420);
  });
  resizeOnDrag(rightHandle, geometry => geometry.rightWidth, (width, delta) => {
    panelWidth = clampPixels(width - delta, rightMinimum, Math.max(rightMinimum, viewport * maxRightRatio));
  });

  new ResizeObserver(() => {
    const next = frame.clientWidth;
    if (!next || viewport === next) return;
    if (frameMode(viewport) !== frameMode(next)) narrowSidebarOpen = false;
    viewport = next;
    panelInstant = false;
    render();
  }).observe(frame);

  return {
    start() { render(); },
    closeDrawer,
    /** @param {Presentation} next */
    setRightbar(next) {
      const docked = frameMode(viewport) !== 'drawer' && next.kind === 'expanded' && next.mode === 'push';
      panelInstant = !!current?.fullscreen && (next.kind === 'collapsed' || docked);
      if (next.kind === 'expanded' && panel.kind === 'collapsed') {
        panelWidth ??= Math.max(rightMinimum, Math.round(viewport * defaultRightRatio));
        if (frameMode(viewport) !== 'desktop') narrowSidebarOpen = false;
      }
      panel = next;
      render(true);
    },
    geometry: () => current,
  };
}
