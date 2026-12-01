/** @typedef {import('../types/platform.js').Workbook} Workbook */
/** @typedef {import('../types/platform.js').SheetLibrary} SheetLibrary */
/** @typedef {import('../types/platform.js').Sheet} Sheet */
/** @typedef {import('../types/platform.js').CellRange} CellRange */
import { element } from './dom.js';

/** @param {Workbook} book @param {string} path */
function packageXml(book, path) {
  const bytes = book.files?.[path]?.content;
  return bytes && new DOMParser().parseFromString(new TextDecoder().decode(Uint8Array.from(bytes)), 'application/xml');
}

/** @param {Workbook} book @param {string} name */
function worksheetXml(book, name) {
  const xml = /** @param {string} path */ (path) => packageXml(book, path);
  const workbook = xml('xl/workbook.xml');
  const sheet = [...(workbook?.getElementsByTagNameNS('*', 'sheet') ?? [])]
    .find(item => item.getAttribute('name') === name);
  const id = sheet?.getAttributeNS('http://schemas.openxmlformats.org/officeDocument/2006/relationships', 'id');
  if (!id) return undefined;
  const relations = xml('xl/_rels/workbook.xml.rels');
  const relation = [...(relations?.getElementsByTagNameNS('*', 'Relationship') ?? [])]
    .find(item => item.getAttribute('Id') === id);
  const target = relation?.getAttribute('Target');
  if (!target) return undefined;
  const path = new URL(target, 'https://workbook.invalid/xl/').pathname.slice(1);
  return xml(path);
}

/** @param {Document | Element | undefined} xml @param {string} tag */
const tags = (xml, tag) => [...(xml?.getElementsByTagNameNS('*', tag) ?? [])];
const rgb = /** @param {string | null} [value] */ (value) => value && /^([0-9a-f]{2})?[0-9a-f]{6}$/i.test(value) ? '#' + value.slice(-6) : undefined;

/** @param {Document | undefined} document */
function styleCells(document) {
  const xfs = tags(document, 'cellXfs')[0]?.children ?? [];
  const fonts = tags(document, 'fonts')[0]?.children ?? [];
  const fills = tags(document, 'fills')[0]?.children ?? [];
  const borders = tags(document, 'borders')[0]?.children ?? [];
  return [...xfs].map(format => {
    const font = fonts[Number(format.getAttribute('fontId'))];
    const fill = fills[Number(format.getAttribute('fillId'))];
    const border = borders[Number(format.getAttribute('borderId'))];
    const color = rgb(tags(font, 'color')[0]?.getAttribute('rgb'));
    const background = rgb(tags(fill, 'fgColor')[0]?.getAttribute('rgb'));
    /** @type {Record<string,string|undefined>} */
    const css = {
      color, backgroundColor: background,
      fontWeight: tags(font, 'b').length ? 'bold' : undefined,
      fontStyle: tags(font, 'i').length ? 'italic' : undefined,
    };
    for (const edge of ['left', 'right', 'top', 'bottom']) {
      const node = tags(border, edge)[0];
      const style = node?.getAttribute('style');
      if (!style) continue;
      const line = /dash/i.test(style) ? 'dashed' : /dot/i.test(style) ? 'dotted' : style === 'double' ? 'double' : 'solid';
      const width = style === 'thick' || style === 'double' ? 3 : style.startsWith('medium') ? 2 : 1;
      css['border' + edge.charAt(0).toUpperCase() + edge.slice(1)] = width + 'px ' + line + ' ' + (rgb(tags(node, 'color')[0]?.getAttribute('rgb')) ?? 'currentColor');
    }
    return Object.fromEntries(Object.entries(css).filter(([, value]) => value));
  });
}

/** @param {SheetLibrary} xlsx @param {Workbook} book @param {HTMLElement} toolbar @param {HTMLElement} body */
export function showWorkbook(xlsx, book, toolbar, body) {
  const tabs = element('div', 'howhow-sheet-tabs');
  tabs.role = 'tablist';
  tabs.ariaLabel = '工作表';
  const formula = element('input', 'field-input howhow-sheet-formula');
  formula.readOnly = true;
  formula.ariaLabel = '公式栏';
  const address = element('span', 'howhow-sheet-address');
  toolbar.prepend(tabs, address, formula);
  /** @type {Map<string,HTMLButtonElement>} */
  const buttons = new Map([]);
  /** @type {Map<string,[number,number]>} */
  const positions = new Map([]);
  /** @type {string | undefined} */
  let active;
  /** @type {Sheet | undefined} */
  let sheet;
  /** @type {(HTMLTableCellElement | undefined)[][]} */
  let cells = [];
  /** @type {HTMLTableCellElement | undefined} */
  let start;
  /** @type {HTMLTableCellElement | undefined} */
  let end;
  /** @type {HTMLTableCellElement[]} */
  let selected = [];
  const styles = styleCells(packageXml(book, 'xl/styles.xml'));
  body.classList.add('howhow-sheet-scroll');
  const scroller = body.closest('.file-document-scroll');
  const observer = new ResizeObserver(() => {
    const height = (scroller?.clientHeight ?? 0) - toolbar.offsetHeight;
    if (height > 0) body.style.maxHeight = height + 'px';
  });
  observer.observe(toolbar);
  if (scroller) observer.observe(scroller);

  /** @param {HTMLTableCellElement | null | undefined} cell */
  function select(cell, extend = false, focus = false) {
    if (!cell) return;
    if (!extend || !start) start = cell;
    if (end) end.tabIndex = -1;
    end = cell;
    end.tabIndex = 0;
    const row = Number(cell.dataset.row);
    const col = Number(cell.dataset.col);
    const r0 = Math.min(row, Number(start.dataset.row));
    const r1 = Math.max(row, Number(start.dataset.row));
    const c0 = Math.min(col, Number(start.dataset.col));
    const c1 = Math.max(col, Number(start.dataset.col));
    for (const previous of selected) previous.removeAttribute('aria-selected');
    selected = [];
    for (let r = r0; r <= r1; r++) {
      for (let c = c0; c <= c1; c++) {
        const item = cells[r]?.[c];
        if (item && !item.hidden && !item.parentElement?.hidden && !selected.includes(item)) {
          item.ariaSelected = 'true';
          selected.push(item);
        }
      }
    }
    const name = xlsx.utils.encode_cell({ r: row, c: col });
    const value = sheet?.[name];
    address.textContent = name;
    formula.value = value?.f ? '=' + value.f : String(value?.v ?? '');
    if (focus) end.focus();
  }

  /** @param {string} name */
  function show(name) {
    if (active && end) positions.set(active, [Number(end.dataset.row), Number(end.dataset.col)]);
    active = name;
    sheet = book.Sheets[name];
    if (!sheet) return;
    start = end = undefined;
    selected = [];
    for (const [key, button] of buttons) {
      button.ariaSelected = String(key === name);
      button.tabIndex = key === name ? 0 : -1;
    }
    const extent = xlsx.utils.decode_range(sheet['!ref'] ?? 'A1');
    const rows = Math.min(1000, extent.e.r + 1);
    const cols = Math.min(100, extent.e.c + 1);
    const xml = worksheetXml(book, name);
    const pane = tags(xml, 'pane')[0];
    const frozen = pane?.getAttribute('state')?.startsWith('frozen') ? Math.min(rows, Number(pane.getAttribute('ySplit')) || 0) : 0;
    const styleIds = new Map(tags(xml, 'c').map(cell => [cell.getAttribute('r'), Number(cell.getAttribute('s'))]));
    /** @type {Map<number,CellRange>} */ const merges = new Map([]);
    for (const { s, e } of sheet['!merges'] ?? []) {
      const range = { s, e: { r: Math.min(e.r, rows - 1), c: Math.min(e.c, cols - 1) } };
      for (let row = s.r; row <= range.e.r; row++) {
        for (let col = s.c; col <= range.e.c; col++) merges.set(row * cols + col, range);
      }
    }
    const table = element('table', 'howhow-sheet');
    table.role = 'grid';
    table.ariaLabel = name;
    const head = table.createTHead().insertRow();
    head.append(element('th'));
    for (let col = 0; col < cols; col++) {
      const heading = element('th', '', xlsx.utils.encode_col(col));
      const props = sheet['!cols']?.[col];
      heading.hidden = !!props?.hidden;
      if (props?.wpx && props.wpx > 0) heading.style.minWidth = props.wpx + 'px';
      head.append(heading);
    }
    const data = table.createTBody();
    cells = [];
    for (let row = 0; row < rows; row++) {
      const tr = data.insertRow();
      const rowProps = sheet['!rows']?.[row];
      tr.hidden = !!rowProps?.hidden;
      if (rowProps?.hpx && rowProps.hpx > 0) tr.style.height = rowProps.hpx + 'px';
      if (row < frozen) {
        tr.dataset.frozen = '';
        tr.style.setProperty('--howhow-sheet-row-top', 27 * (row + 1) + 'px');
      }
      const label = element('th', '', String(row + 1));
      label.scope = 'row';
      tr.append(label);
      /** @type {(HTMLTableCellElement | undefined)[]} */
      const line = [];
      for (let col = 0; col < cols; col++) {
        const merged = merges.get(row * cols + col);
        if (merged && (row !== merged.s.r || col !== merged.s.c)) {
          line.push(row === merged.s.r ? line[merged.s.c] : cells[merged.s.r]?.[merged.s.c]);
          continue;
        }
        const address = xlsx.utils.encode_cell({ r: row, c: col });
        const value = sheet[address];
        const cell = element('td', '', value?.w ?? String(value?.v ?? ''));
        cell.hidden = !!sheet['!cols']?.[col]?.hidden;
        if (merged) {
          cell.colSpan = merged.e.c - col + 1;
          cell.rowSpan = merged.e.r - row + 1;
        }
        Object.assign(cell.style, styles[styleIds.get(address) ?? -1] ?? {});
        cell.role = 'gridcell';
        cell.tabIndex = -1;
        cell.dataset.row = String(row);
        cell.dataset.col = String(col);
        tr.append(cell);
        line.push(cell);
      }
      cells.push(line);
    }
    table.addEventListener('click', event => select(event.target instanceof Element ? event.target.closest('td') : null, event.shiftKey, true));
    table.addEventListener('keydown', event => {
      if (!end || event.isComposing) return;
      const row = Number(end.dataset.row);
      const col = Number(end.dataset.col);
      /** @type {Record<string,[number,number]>} */
      const moves = { ArrowUp: [row - 1, col], ArrowDown: [row + 1, col], ArrowLeft: [row, col - 1], ArrowRight: [row, col + 1] };
      const next = moves[event.key];
      if (next && !event.ctrlKey && !event.metaKey && !event.altKey) {
        event.preventDefault();
        const [dr, dc] = [next[0] - row, next[1] - col];
        let [r, c] = next;
        while (r >= 0 && r < rows && c >= 0 && c < cols) {
          const target = cells[r]?.[c];
          if (target && target !== end && !target.hidden && !target.parentElement?.hidden) { select(target, event.shiftKey, true); break; }
          r += dr; c += dc;
        }
      }
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'c') {
        event.preventDefault();
        /** @type {Map<string,string[]>} */ const lines = new Map([]);
        for (const cell of selected) {
          const row = cell.dataset.row ?? '';
          const values = lines.get(row) ?? [];
          values.push(cell.textContent ?? '');
          lines.set(row, values);
        }
        const text = [...lines.values()].map(values => values.join('\t')).join('\n');
        void navigator.clipboard.writeText(text);
      }
    });
    body.replaceChildren(table);
    if (extent.e.r >= rows || extent.e.c >= cols) {
      body.append(element('p', 'detail-metadata', '仅预览前 1000 行、100 列。下载可查看完整文件。'));
    }
    const [r, c] = positions.get(name) ?? [0, 0];
    select(cells[r]?.[c] ?? cells[0]?.[0]);
  }

  for (const name of book.SheetNames) {
    if (book.Workbook?.Sheets?.find(item => item.name === name)?.Hidden) continue;
    const button = element('button', 'conversation-tab', name);
    button.type = 'button';
    button.role = 'tab';
    button.addEventListener('click', () => show(name));
    tabs.append(button);
    buttons.set(name, button);
  }
  tabs.addEventListener('keydown', event => {
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    const names = [...buttons.keys()];
    if (!names.length || !active) return;
    const offset = event.key === 'ArrowLeft' ? -1 : 1;
    const name = names[(names.indexOf(active) + offset + names.length) % names.length];
    if (name === undefined) return;
    show(name);
    buttons.get(name)?.focus();
  });
  const first = buttons.keys().next();
  if (!first.done) show(first.value);
  return () => observer.disconnect();
}
