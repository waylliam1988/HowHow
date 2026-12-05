import Anser from './assets/anser.mjs';

/** @typedef {{color?:string, backgroundColor?:string, fontWeight?:number, opacity?:number,
 * fontStyle?:string, textDecoration?:string, visibility?:string}} Style */
/** @typedef {{text:string, style:Style | undefined}} Span */
/** @typedef {{text:string, graphic:string, continuation?:true}} Cell */

/** @type {ReadonlyMap<string,string>} */
const palette = new Map([
  ['0,0,0', 'label-primary'], ['255,255,255', 'label-primary'], ['85,85,85', 'label-tertiary'],
  ['187,0,0', 'state-error-primary'], ['255,85,85', 'state-error-secondary'],
  ['0,187,0', 'state-success-primary'], ['0,255,0', 'state-success-secondary'],
  ['187,187,0', 'state-warn-primary'], ['255,255,85', 'state-warn-secondary'],
  ['0,0,187', 'state-business-primary'],
]);
/** @type {ReadonlyMap<string,string>} */
const blues = new Map([
  ['85,85,255','--howhow-static-blue-400'], ['0,187,187','--howhow-static-blue-600'],
  ['85,255,255','--howhow-static-blue-500'],
]);
/** @type {ReadonlyMap<string,Style>} */
const decoration = new Map([
  ['bold', {fontWeight: 700}], ['dim', {opacity: 0.7}], ['italic', {fontStyle: 'italic'}],
  ['underline', {textDecoration: 'underline'}], ['strikethrough', {textDecoration: 'line-through'}],
  ['hidden', {visibility: 'hidden'}],
]);

/** @param {ReturnType<typeof Anser.ansiToJson>[number]} chunk */
function styleFor(chunk) {
  /** @type {Style} */
  const style = {};
  if (chunk.bg !== null) style.backgroundColor = 'rgb(' + chunk.bg + ')';
  if (chunk.fg !== null) {
    const rgb = chunk.fg.replaceAll(' ', '');
    const semantic = palette.get(rgb);
    const color = semantic ? '--howhow-' + semantic : blues.get(rgb);
    style.color = chunk.bg === null && color ? 'var(' + color + ')' : 'rgb(' + chunk.fg + ')';
  }
  for (const name of chunk.decorations) Object.assign(style, decoration.get(name));
  return Object.keys(style).length ? style : undefined;
}

const escape = '\x1b[';
const reset = escape + '0m';
const csiOrText = /\x1b\[([0-?]*)[ -/]*([@-~])|[^\x1b]+/g;
const overprint = /[\r\b]|\x1b\[[0-?]*[ -/]*K/;
const combining = /\p{Mn}|\p{Me}|\p{Cf}/u;
const doubleWidth = /\p{Script=Han}|\p{Script=Hiragana}|\p{Script=Katakana}|\p{Script=Hangul}|\p{Emoji_Presentation}|[\u3000-\u303e\uff01-\uff60]/u;

const clearAttributes = new Map([
  [22, [1, 2]], [23, [3]], [24, [4]], [25, [5, 6]], [27, [7]], [28, [8]], [29, [9]],
]);

class Rendition {
  /** @type {Set<number>} */
  #attributes = new Set([]);
  #foreground = '';
  #background = '';

  get sequence() {
    const params = [...this.#attributes].map(String);
    if (this.#foreground) params.push(this.#foreground);
    if (this.#background) params.push(this.#background);
    return params.length ? escape + params.join(';') + 'm' : '';
  }

  /** @param {string} parameters */
  apply(parameters) {
    const codes = parameters.split(';');
    for (let index = 0; index < codes.length; index++) {
      const code = Number(codes[index]);
      if (code === 0) {
        this.#attributes.clear();
        this.#foreground = '';
        this.#background = '';
        continue;
      }
      const foreground = code >= 30 && code <= 38 || code >= 90 && code <= 97;
      const background = code >= 40 && code <= 48 || code >= 100 && code <= 107;
      if (foreground || background) {
        const mode = code === 38 || code === 48 ? codes[index + 1] : undefined;
        const colorSize = mode === '5' ? 3 : mode === '2' ? 5 : 1;
        const color = codes.slice(index, index + colorSize).join(';');
        if (foreground) this.#foreground = color;
        else this.#background = color;
        index += colorSize - 1;
      } else if (code === 39) this.#foreground = '';
      else if (code === 49) this.#background = '';
      else {
        const clears = clearAttributes.get(code);
        if (clears) for (const attr of clears) this.#attributes.delete(attr);
        else if (Number.isFinite(code)) this.#attributes.add(code);
      }
    }
  }
}

/** @param {string} row @param {Rendition} rendition */
function paintRow(row, rendition) {
  const initial = rendition.sequence;
  const replay = overprint.test(row);
  /** @type {(Cell | undefined)[]} */
  const line = [];
  let column = 0;
  let graphic = initial;

  /** @param {number} index */
  function clear(index) {
    const current = line[index];
    if (current?.continuation && index > 0) line[index - 1] = {text: ' ', graphic};
    if (current && doubleWidth.test(current.text) && line[index + 1]?.continuation) {
      line[index + 1] = {text: ' ', graphic};
    }
    line[index] = {text: ' ', graphic};
  }

  for (const [content, parameters, command] of row.matchAll(csiOrText)) {
    if (command === 'm') {
      rendition.apply(parameters ?? '');
      if (replay) graphic = rendition.sequence;
    } else if (replay && command === 'K') {
      const scope = parameters?.split(';', 1)[0];
      if (scope === '1') for (let index = 0; index <= column; index++) clear(index);
      else line.length = scope === '2' ? 0 : column;
    } else if (replay && command === undefined && content !== undefined) {
      for (const character of content) {
        if (character === '\r') column = 0;
        else if (character === '\b') column = Math.max(0, column - 1);
        else if (character === '\t') {
          const stop = column + 8 - column % 8;
          for (; column < stop; column++) line[column] ??= {text: ' ', graphic};
        } else if (combining.test(character)) {
          let index = column - 1;
          if (line[index]?.continuation) index -= 1;
          const prior = line[index];
          if (prior) prior.text += character;
        } else {
          clear(column);
          line[column++] = {text: character, graphic};
          if (doubleWidth.test(character)) line[column++] = {text: '', graphic, continuation: true};
        }
      }
    }
  }

  if (!replay) return row;
  let result = '';
  let drawn = initial;
  for (const [index, cell] of line.entries()) {
    const next = cell?.graphic ?? '';
    if (next !== drawn) {
      result += (drawn ? reset : '') + next;
      drawn = next;
    }
    const lead = line[index - 1];
    result += cell?.continuation && (!lead || !doubleWidth.test(lead.text)) ? ' ' : cell?.text ?? ' ';
  }
  const end = rendition.sequence;
  return result + (drawn === end ? '' : (drawn ? reset : '') + end);
}

/** @param {string} output @returns {Span[][]} */
export function parseAnsiLines(output) {
  const clean = output
    .replace(/\x1b\[[0-?]*[ -/]*$/, '')
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b(?!\[)[ -/]*[0-~]?/g, '');
  const rendition = new Rendition();
  const rendered = clean.split('\n').map(row => paintRow(row.replace(/\r+$/, ''), rendition)).join('\n');
  const text = rendered.replace(/[\x00-\x07\x0b-\x1a\x1c-\x1f\x7f]/g, '');
  /** @type {Span[][]} */
  const lines = [[]];
  for (const chunk of Anser.ansiToJson(text, {json: true, remove_empty: true})) {
    const style = styleFor(chunk);
    const [first, ...rest] = chunk.content.split('\n');
    if (first) lines.at(-1)?.push({text: first, style});
    for (const next of rest) lines.push(next ? [{text: next, style}] : []);
  }
  return lines;
}

/** @param {ParentNode} target @param {Span[]} line */
export function appendAnsiSpans(target, line) {
  for (const { text, style } of line) {
    if (!style) {
      target.append(document.createTextNode(text));
    } else {
      const span = document.createElement('span');
      span.textContent = text;
      Object.assign(span.style, style);
      target.append(span);
    }
  }
}

/** @param {HTMLElement} target @param {string} output */
export function renderAnsiOutput(target, output) {
  const fragment = document.createDocumentFragment();
  for (const [index, line] of parseAnsiLines(output).entries()) {
    if (index > 0) fragment.append('\n');
    appendAnsiSpans(fragment, line);
  }
  target.replaceChildren(fragment);
}
