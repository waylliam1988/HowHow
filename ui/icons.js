const namespace = 'http://www.w3.org/2000/svg';
const idPrefix = 'howhow-icon-';

const plus = 'M8 2v12M2 8h12';
const close = 'M3 3l10 10M13 3 3 13';
const circle = 'M14.5 8a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0Z';
const folder = 'M1.5 4a1 1 0 0 1 1-1H6l2 2h5.5a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1Z';
const openFolder = 'M1.5 12.5V4a1 1 0 0 1 1-1H6l2 2h4.5a1 1 0 0 1 1 1v1.5M1.5 12.5l2-5H15l-2 6h-10a1.5 1.5 0 0 1-1.5-1Z';
const bubble = 'M8 2C4.4 2 1.5 4.6 1.5 8c0 1.2.4 2.3 1 3.2l-.9 2.9 3.3-.9c.9.5 2 .8 3.1.8 3.6 0 6.5-2.6 6.5-6S11.6 2 8 2Z';
const newChat = bubble + 'M8 5.5v5M5.5 8h5';
const pin = 'M5 2h6l-1 4 2.5 2.5v1h-9v-1L6 6Z';
const windowFrame = 'M2 3.5a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1Z';
const archive = 'M2 2.5h12v3H2Zm1 3v8h10v-8';
const database = 'M14 4.5c0 1.4-2.7 2.5-6 2.5S2 5.9 2 4.5 4.7 2 8 2s6 1.1 6 2.5ZM2 4.5v7c0 1.4 2.7 2.5 6 2.5s6-1.1 6-2.5v-7M2 8c0 1.4 2.7 2.5 6 2.5s6-1.1 6-2.5';

/** @typedef {{ line: string, fill?: string, weight?: number, viewBox?: string, round?: boolean }} Drawing */
/** @type {Map<string, Drawing>} */
const drawings = new Map([
  ['plus-outline', { line: plus }],
  ['plus-outline-medium', { line: plus, weight: 1.3 }],
  ['close-outline', { line: 'M2.5 2.5l11 11m0-11-11 11' }],
  ['close-fill', { line: 'M3.5 3.5l9 9m0-9-9 9', viewBox: '1 1 14 14' }],
  ['api-outline', { line: 'M2 3l5 5-5 5m7 0h5' }],
  ['clock-outline', { line: circle + 'M8 4v4.5l3 1.5' }],
  ['check-circle-outline', { line: circle + 'M4.5 8 7 10.5 11.5 6' }],
  ['pause-outline', { line: circle + 'M6.5 5v6m3-6v6' }],
  ['warning-outline', { line: circle + 'M8 4.3v5.5m0 1v1' }],
  ['drag-handle-outline', { line: 'M4 5h8M4 8h8m-8 3h8', round: true }],
  ['chevrons-up-down-outline', { line: 'm5 6 3-3 3 3m-6 4 3 3 3-3', round: true }],
  ['flat-list-outline', { line: 'M6 3.5h7.5M6 8h7.5M6 12.5h7.5', fill: 'M2 3h1v1H2Zm0 4.5h1v1H2Zm0 4.5h1v1H2Z' }],
  ['ellipsis-outline', { line: '', fill: [3, 8, 13].map(x => 'M' + x + ' 7a1 1 0 1 1 0 2 1 1 0 1 1 0-2Z').join('') }],
  ['panel-left-outline', { line: 'M2.5 1.5h11a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1v-11a1 1 0 0 1 1-1Zm3 0v13' }],
  ['dock-split', { line: windowFrame + 'M8 2.5v11' }],
  ['followsystem-medium', { line: windowFrame + 'M5 15h6', weight: 1.3 }],
  ['sliders-two-outline', { line: 'M1.5 5h6m4 0h3m-13 6h2m4 0h7M11.5 5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm-4 6a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z' }],
  ['compass', { line: circle, fill: 'm10.8 5.2-1.7 3.9-3.9 1.7 1.7-3.9Z' }],
  ['exit-fullscreen', { line: 'M9.5 2v4.5H14M2 9.5h4.5V14' }],
  ['code-outline', { line: 'M6.3 1.5l-1.8 13m7-13-1.8 13M2.4 5.5h11.7M1.9 10.5h11.7' }],
  ['eye-outline', { line: 'M1.5 8c2-3 4.2-4.6 6.5-4.6s4.5 1.6 6.5 4.6c-2 3-4.2 4.6-6.5 4.6s-4.5-1.6-6.5-4.6Zm8.5 0a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z' }],
  ['download-outline', { line: 'M8 2v8m-3-3 3 3 3-3M2 10v3a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1v-3' }],
  ['archive-outline', { line: archive + 'M6 9h4' }],
  ['archive-check-outline', { line: archive + 'm6 9 1.5 1.5L10 8', round: true }],
  ['edit-outline', { line: 'M8 2.5H4A1.5 1.5 0 0 0 2.5 4v8A1.5 1.5 0 0 0 4 13.5h8a1.5 1.5 0 0 0 1.5-1.5V8M7 9l6.5-6.5' }],
  ['file-diff-outline', { line: 'M4 1.5h5l3.5 3.5v8A1.5 1.5 0 0 1 11 14.5H4A1.5 1.5 0 0 1 2.5 13V3A1.5 1.5 0 0 1 4 1.5ZM9 1.5V5h3.5M5.5 8h4m-2-2v4m-2 2h4' }],
  ['triangle-right-fill', { line: '', fill: 'm5.5 3.5 6 4.5-6 4.5Z' }],
  ['search-outline', { line: 'M11.5 6.5a5 5 0 1 1-10 0 5 5 0 0 1 10 0Zm-1.5 3.5 4.5 4.5' }],
  ['check-outline', { line: 'm2.25 8.5 3.3 3.3q.7.7 1.4-.1L13.75 4' }],
  ['inspect-outline', { line: 'M4.7 4.5 1.5 8l3.2 3.5m6.6-7L14.5 8l-3.2 3.5m-2-8-2.6 9' }],
  ['light-medium', { line: 'M12 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0ZM8 1v1.5m0 11V15M1 8h1.5m11 0H15M3 3l1 1m8 8 1 1m0-10-1 1m-8 8-1 1', weight: 1.3 }],
  ['wrap-lines-outline', { line: 'M2 3.5h12M2 7.5h9a2.5 2.5 0 0 1 0 5H8m2-2-2 2 2 2m-8-3h4', round: true }],
  ['new-chat-outline', { line: newChat }],
  ['new-chat-medium', { line: newChat, weight: 1.3 }],
  ['copy-outline', { line: 'M5 2h7a2 2 0 0 1 2 2v7M4 5h6a1.5 1.5 0 0 1 1.5 1.5v6A1.5 1.5 0 0 1 10 14H4a1.5 1.5 0 0 1-1.5-1.5v-6A1.5 1.5 0 0 1 4 5Z' }],
  ['think-outline', { line: 'M8 2v2m0 8v2M2 8h2m8 0h2M3.8 3.8l1.4 1.4m5.6 5.6 1.4 1.4m0-8.4-1.4 1.4m-5.6 5.6-1.4 1.4', fill: 'M9.5 8a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z' }],
  ['browse-outline', { line: 'M3.5 1.5h9a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1v-11a1 1 0 0 1 1-1ZM5 6h6M5 9h4' }],
  ['send-outline', { line: 'M8 14V2M3 7l5-5 5 5', round: true }],
  ['folder-open-outline', { line: openFolder }],
  ['folder-open', { line: openFolder }],
  ['folder-close', { line: folder }],
  ['nowrap-fill', { line: 'M1.5 2v12m13-12v12M4 8h8m-3-3 3 3-3 3' }],
  ['wrap-fill', { line: 'M4 5h5a3 3 0 0 1 0 6H5m2-2-2 2 2 2' }],
  ['trash-outline', { line: 'M2 4h12M6 4V2h4v2M3.5 4l.8 10h7.4l.8-10M6.5 6.5v5m3-5v5' }],
  ['fullscreen', { line: 'M8.5 2H14v5.5M14 2 9 7M7.5 14H2V8.5m0 5.5 5-5' }],
  ['pin-fill', { line: 'M8 9v5', fill: pin }],
  ['pin-outline', { line: pin + 'M8 9.5V14' }],
  ['workspace-tree-outline', { line: 'M3 2v10h4M3 5h4m0-2h6v4H7Zm0 7h6v4H7Z' }],
  ['queue-outline', { line: bubble + 'M5 6.5h6M5 9.5h4' }],
  ['layers-outline', { line: 'm8 2 6.5 3.5L8 9 1.5 5.5ZM1.5 8.5 8 12l6.5-3.5M1.5 11.5 8 15l6.5-3.5' }],
  ['dock-zone-left', { line: windowFrame, fill: 'M3.5 4H7v8H3.5Z' }],
  ['dock-zone-right', { line: windowFrame, fill: 'M9 4h3.5v8H9Z' }],
  ['dock-zone-center', { line: windowFrame, fill: 'M4 4.5h8v7H4Z' }],
  ['project-add-outline', { line: folder + 'M8 6.5v5M5.5 9h5' }],
  ['unarchive-outline', { line: archive + 'M8 11V7m-2 2 2-2 2 2' }],
  ['archive-off-outline', { line: 'M2 2l12 12M2 4.5v1h3.5m2 0H14v-3H5m-2 3v8h8.5m1.5-2V5.5' }],
  ['settings-outline', { line: 'M8 1.5v2m0 9v2M1.5 8h2m9 0h2M3.5 3.5 5 5m6 6 1.5 1.5m0-9L11 5m-6 6-1.5 1.5M12.5 8a4.5 4.5 0 1 1-9 0 4.5 4.5 0 0 1 9 0Zm-3 0a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z' }],
  ['dark-medium', { line: 'M13.6 10.9a6 6 0 0 1-8.5-8.5 6.2 6.2 0 1 0 8.5 8.5Z', weight: 1.3 }],
  ['branch-outline', { line: 'M4 5v6m0-3h5a3 3 0 0 0 3-3M5.5 3.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Zm0 9a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Zm8-9a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z' }],
  ['refresh-outline', { line: 'M13.5 7a5.6 5.6 0 0 0-10-2.4L2 7m0-4v4h4m-3.5 2a5.6 5.6 0 0 0 10 2.4L14 9m0 4V9h-4' }],
  ['database-outline', { line: database }],
  ['gauge-outline', { line: 'M3.3 13a6.2 6.2 0 1 1 9.4 0M8 9l3.5-3.5', fill: 'M9 9a1 1 0 1 1-2 0 1 1 0 0 1 2 0Z' }],
  ['question-outline', { line: circle + 'M6 6.2a2 2 0 1 1 3.1 1.7C8.3 8.5 8 8.6 8 9.5m0 1.5v1', round: true }],
  ['settings-medium', { line: 'M8 1.5 9 3.7l2 .6 2-.9 1.4 2.4-1.6 1.5v1.4l1.6 1.5-1.4 2.4-2-.9-2 .6L8 14.5l-1-2.2-2-.6-2 .9-1.4-2.4 1.6-1.5V7.3L1.6 5.8 3 3.4l2 .9 2-.6Zm1.8 6.5a1.8 1.8 0 1 1-3.6 0 1.8 1.8 0 0 1 3.6 0Z', weight: 1.3 }],
  ['data-medium', { line: 'M1.5 4v7c0 1.2 2.5 2.2 5.5 2.2h.5M1.5 8c0 1.2 2.5 2.2 5.5 2.2M12.5 4v3m0-3c0 1.2-2.5 2.2-5.5 2.2s-5.5-1-5.5-2.2S4 1.8 7 1.8s5.5 1 5.5 2.2Zm-.5 6v4m-2-2h4', weight: 1.3 }],
  ['primary-send', { line: 'M8 14V2m-5 5 5-5 5 5', weight: 2, round: true }],
  ['primary-stop', { line: '', fill: 'M6 3h4a3 3 0 0 1 3 3v4a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3Z' }],
  ['primary-retry', { line: '', fill: 'M5 3v10l8-5Z' }],
]);

for (const [direction, line] of Object.entries({
  up: 'm4 10 4-4 4 4',
  right: 'm6 4 4 4-4 4',
  down: 'm4 6 4 4 4-4',
  left: 'm10 4-4 4 4 4',
})) {
  drawings.set('chevron-' + direction + '-outline', { line, viewBox: '1 1 14 14', round: true });
}

/** @param {string} outline */
function path(outline) {
  const node = document.createElementNS(namespace, 'path');
  node.setAttribute('d', outline);
  return node;
}

export function mountIcons() {
  const sprite = document.createElementNS(namespace, 'svg');
  sprite.setAttribute('aria-hidden', 'true');
  sprite.dataset.howhowIconSprite = '';
  sprite.style.cssText = 'position:absolute;width:0;height:0;overflow:hidden';

  for (const [name, drawing] of drawings) {
    const symbol = document.createElementNS(namespace, 'symbol');
    symbol.id = idPrefix + name;
    symbol.setAttribute('viewBox', drawing.viewBox ?? '0 0 16 16');
    if (drawing.line) {
      const line = path(drawing.line);
      line.setAttribute('fill', 'none');
      line.setAttribute('stroke', 'currentColor');
      line.setAttribute('stroke-width', String(drawing.weight ?? 1));
      line.setAttribute('vector-effect', 'non-scaling-stroke');
      if (drawing.round) {
        line.setAttribute('stroke-linecap', 'round');
        line.setAttribute('stroke-linejoin', 'round');
      }
      symbol.append(line);
    }
    if (drawing.fill) {
      const solid = path(drawing.fill);
      solid.setAttribute('fill', 'currentColor');
      symbol.append(solid);
    }
    sprite.append(symbol);
  }

  document.body.prepend(sprite);
}

/** @param {string} name */
export function icon(name, size = 14) {
  const glyph = drawings.has(name) ? name : 'browse-outline';
  const svg = document.createElementNS(namespace, 'svg');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('aria-hidden', 'true');
  svg.dataset.icon = glyph;
  const use = document.createElementNS(namespace, 'use');
  use.setAttribute('href', '#' + idPrefix + glyph);
  svg.append(use);
  return svg;
}
