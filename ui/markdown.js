import { errorMessage } from './validation.js';

/** @typedef {import('./assets/marked.esm.js').Token} Token */
/** @typedef {{number:number,text:string,count:number}} Footnote */
/** @typedef {{raw:string,type:Token['type'],lang:string|undefined,node:HTMLElement|Text}} RenderEntry */
/** @typedef {{project:string,paths:readonly string[]}} MarkdownFiles */
/** @typedef {{entries:RenderEntry[],prefix:string,signature:string,text:string,streaming:boolean,fileKey:string,footnotes?:HTMLElement}} RenderState */
import { marked } from './assets/marked.esm.js';
import { element, icon, setText } from './dom.js';
import { highlightCode } from './highlight.js';
import { createCodeToolbar } from './code-card.js';
import { parseFileLink, openFileFrom, projectRelativePath } from './file-links.js';
import { tip } from './popups.js';
import katex from './assets/katex/katex.mjs';
import { copyKatexAsTex } from './copy-tex.js';
import { renderDiffCard } from './changes.js';

/** @type {WeakMap<HTMLElement, RenderState>} */ const renderStates = new WeakMap([]);
/** @type {WeakSet<HTMLElement>} */ const copyHosts = new WeakSet([]);
let documentSerial = 0;
/** @type {{notes:Map<string,Footnote>,prefix:string,streaming:boolean,knownFiles?:MarkdownFiles|undefined}} */
let context = { notes: new Map([]), prefix: '', streaming: false };

marked.use({ extensions: [
  { name: 'mathBlock', level: 'block', start: source => source.search(/\$\$|\\\[/),
    tokenizer(source) {
      const match = /^(?:\$\$[ \t]*\n([\s\S]+?)\n\$\$[ \t]*(?:\n|$)|\$\$([^\n]+?)\$\$[ \t]*(?:\n|$)|\\\[[ \t]*\n?([\s\S]+?)\\\][ \t]*(?:\n|$))/.exec(source);
      if (match) return { type: 'mathBlock', raw: match[0], text: match[1] ?? match[2] ?? match[3] ?? '' };
      return undefined;
    } },
  { name: 'mathInline', level: 'inline', start: source => source.search(/\$|\\\(/),
    tokenizer(source) {
      const tex = /^\\\(([\s\S]+?)\\\)/.exec(source);
      if (tex) return { type: 'mathInline', raw: tex[0], text: tex[1] ?? '' };
      const match = /^(\${1,2})(?!\s|\$)((?:\\.|[^\\\n])+?)(?<!\s)\1(?!\$|\d)/.exec(source);
      if (match) return { type: 'mathInline', raw: match[0], text: match[2] ?? '' };
      return undefined;
    } },
  { name: 'footnoteDefinition', level: 'block', start: source => source.search(/^\[\^[^\]\n]+\]:/m),
    tokenizer(source) {
      const match = /^\[\^([^\]\n]+)\]:[ \t]*([^\n]*(?:\n(?:[ \t]*\n)*(?: {4}|\t)[^\n]*)*)(?:\n|$)/.exec(source);
      if (match) return { type: 'footnoteDefinition', raw: match[0], label: (match[1] ?? '').trim().toLowerCase(), text: (match[2] ?? '').replace(/\n(?: {4}|\t)/g, '\n') };
      return undefined;
    } },
  { name: 'footnoteReference', level: 'inline', start: source => source.indexOf('[^'),
    tokenizer(source) {
      const match = /^\[\^([^\]\n]+)\]/.exec(source);
      if (match) return { type: 'footnoteReference', raw: match[0], label: (match[1] ?? '').trim().toLowerCase() };
      return undefined;
    } },
] });

/** @param {string} text */
function math(text, display = false) {
  const node = element(display ? 'div' : 'span', 'markdown-math');
  // Only KaTeX-generated markup is admitted. Model HTML is still rendered as text.
  node.innerHTML = katex.renderToString(text, { displayMode: display, trust: false, strict: 'ignore', throwOnError: false, maxExpand: 1000, maxSize: 20 });
  const delimiter = display ? '$$' : '$';
  const formula = node.querySelector('.katex');
  formula?.setAttribute('data-math-source', `${delimiter}${text.trim()}${delimiter}`);
  return node;
}

/** @param {{raw:string,href:string}} token */
function linkDestination(token) {
  // Marked treats backslashes before punctuation as escapes, including Windows
  // separators before a filename beginning with an underscore or dot.
  const match = /^\[[\s\S]*?\]\(\s*(?:<([^>]+)>|(\S+?))(?:\s+["'][\s\S]*["'])?\s*\)$/.exec(token.raw ?? '');
  const raw = match?.[1] ?? match?.[2];
  return raw?.includes('\\') && !/^[a-z][a-z\d+.-]+:/i.test(raw) ? raw : token.href;
}

/** @param {string} text */
function knownFileLink(text) {
  if (!context.knownFiles?.paths.length) return undefined;
  const file = parseFileLink(text);
  if (!file) return undefined;
  try {
    const relative = projectRelativePath(file.path, context.knownFiles.project).toLowerCase();
    const path = context.knownFiles.paths.find(value => value.replaceAll('\\', '/').toLowerCase() === relative);
    return path ? { ...file, path } : undefined;
  } catch { return undefined; }
}

/** @param {Token[]} [tokens] @param {boolean} insideLink @returns {DocumentFragment} */
function inline(tokens = [], insideLink = false) {
  const fragment = document.createDocumentFragment();
  for (const token of tokens) {
    /** @type {HTMLElement | Text} */
    let node;
    switch (token.type) {
      case 'strong': node = element('strong'); node.append(inline(token.tokens, insideLink)); break;
      case 'em': node = element('em'); node.append(inline(token.tokens, insideLink)); break;
      case 'del': node = element('del'); node.append(inline(token.tokens, insideLink)); break;
      case 'codespan': {
        const code = element('code', '', token.text);
        const file = insideLink ? undefined : knownFileLink(token.text);
        if (!file) { node = code; break; }
        const link = element('a', 'markdown-fileLink markdown-knownFile'); link.href = '#';
        tip(link, token.text);
        link.addEventListener('click', event => { event.preventDefault(); openFileFrom(link, file.path, file.line, file.endLine); });
        link.append(icon('file-diff-outline', 12), document.createTextNode(token.text));
        code.replaceChildren(link); node = code; break;
      }
      case 'br': node = element('br'); break;
      case 'escape': node = document.createTextNode(token.text); break;
      case 'mathInline': node = context.streaming ? document.createTextNode(token.raw) : math(token.text); break;
      case 'footnoteReference': {
        const note = context.notes.get(token.label);
        if (!note || !token.occurrence) { node = document.createTextNode(token.raw); break; }
        node = element('sup', 'markdown-footnoteRef');
        const link = element('a', '', note.number); link.id = `${context.prefix}-ref-${note.number}-${token.occurrence}`;
        link.href = `#${context.prefix}-note-${note.number}`; link.ariaLabel = `脚注 ${note.number}`;
        link.addEventListener('click', event => { event.preventDefault(); document.getElementById(link.hash.slice(1))?.scrollIntoView({ block: 'nearest' }); });
        node.append(link); break;
      }
      case 'link': {
        const file = parseFileLink(linkDestination(token));
        if (file) {
          const link = element('a', 'markdown-fileLink'); link.href = '#'; tip(link, token.title || token.href);
          link.addEventListener('click', event => { event.preventDefault(); openFileFrom(link, file.path, file.line, file.endLine); });
          link.append(inline(token.tokens, true)); node = link; break;
        }
        /** @type {URL | undefined} */
        let url;
        try { url = new URL(token.href); } catch { /* Invalid and relative targets remain text. */ }
        if (url && ['http:', 'https:', 'mailto:'].includes(url.protocol)) {
          const link = element('a'); link.href = url.href; link.target = '_blank'; link.rel = 'noopener noreferrer';
          if (token.title) tip(link, token.title);
          link.append(inline(token.tokens, true)); node = link;
        } else { node = element('span'); node.append(inline(token.tokens)); }
        break;
      }
      case 'image': {
        const container=element('span','markdown-imageAlt',token.text||'[图片]');node=container;const image=element('img','howhow-inline-image');image.alt=token.text||'图片';image.loading='lazy';image.referrerPolicy='no-referrer';
        const file=parseFileLink(token.href);
        const show=/** @param {string} src */ (src)=>{image.src=src;image.addEventListener('load',()=>container.replaceChildren(image),{once:true});};
        if(file&&!context.streaming)setTimeout(()=>{if(!container.isConnected)return;container.dispatchEvent(new CustomEvent('howhow-load-image',{bubbles:true,detail:{path:file.path,resolve:/** @param {Blob} blob */ (blob)=>{const url=URL.createObjectURL(blob);image.addEventListener('load',()=>URL.revokeObjectURL(url),{once:true});image.addEventListener('error',()=>URL.revokeObjectURL(url),{once:true});show(url);},reject:/** @param {unknown} error */ (error) => tip(container, errorMessage(error))}}));},0);
        break;
      }
      // Raw model HTML is always inert text, never inserted into the live DOM as HTML.
      default: node = token.tokens ? element('span') : document.createTextNode(token.text ?? token.raw ?? '');
        if (node instanceof HTMLElement && token.tokens) node.append(inline(token.tokens, insideLink));
    }
    fragment.append(node);
  }
  return fragment;
}

/** @param {{text:string,lang?:string|undefined}} token */
function codeBlock(token, sourceLines = false) {
  const block = element('div', 'code-block code-card md-code-block');
  block.dataset.codeWrap = 'true';
  const wrap = element('div', 'code-bannerWrap');
  wrap.append(createCodeToolbar({ language: token.lang, copyText: () => block.querySelector('code')?.textContent ?? '',
    wrapped: true, onWrap: enabled => { block.dataset.codeWrap = String(enabled); } }));
  const content = element('div', 'code-content'); content.dataset.codeBlockContent = '';
  const pre = element('pre', 'code-plain');
  const source = token.text.replace(/\n$/, '');
  const code = element('code');
  if (sourceLines) {
    for (const [index, line] of source.split('\n').entries()) {
      if (index > 0) code.append('\n');
      code.append(element('span', 'line', line));
    }
  } else {
    code.textContent = source;
  }
  pre.append(code);
  queueMicrotask(() => highlightCode(code, source, token.lang));
  const generated = element('div'); generated.append(pre); content.append(generated); block.append(wrap, content);
  return block;
}

/** @param {import("./assets/marked.esm.js").Token} token */
function block(token) {
  /** @type {HTMLElement | Text} */
  let node;
  switch (token.type) {
    case 'heading': node = element(`h${token.depth}`); node.append(inline(token.tokens)); break;
    case 'paragraph': node = element('p'); node.append(inline(token.tokens)); break;
    case 'text': node = element('p'); node.append(inline(token.tokens ?? [{ type: 'text', raw: token.raw, text: token.text }])); break;
    case 'code':
      if (/^(?:diff|patch)$/.test(token.lang ?? '')) { const path = /^\+\+\+ (?:b\/)?(.+)$/m.exec(token.text)?.[1] ?? ''; node = renderDiffCard({ path, diff: token.text }, { maxLines: Infinity }); node.classList.add('md-code-block'); }
      else node = !context.streaming && /^(?:math|latex|tex)$/.test(token.lang ?? '') ? math(token.text, true) : codeBlock(token);
      break;
    case 'mathBlock': node = context.streaming ? element('p', '', token.raw) : math(token.text, true); break;
    case 'footnoteDefinition': node = document.createTextNode(''); break;
    case 'hr': node = element('hr'); break;
    case 'blockquote': node = element('blockquote'); for (const child of token.tokens) node.append(block(child)); break;
    case 'list':
      node = element(token.ordered ? 'ol' : 'ul');
      if (node instanceof HTMLOListElement && typeof token.start === 'number' && token.start !== 1) node.start = token.start;
      for (const item of token.items) {
        const li = element('li');
        if (item.task) { const box = element('input'); box.type = 'checkbox'; box.checked = item.checked === true; box.disabled = true; li.append(box); }
        for (const child of item.tokens) {
          if (child.type === 'text' && !token.loose) li.append(inline(child.tokens));
          else li.append(block(child));
        }
        node.append(li);
      }
      break;
    case 'table': {
      const wide = token.header.length >= 4;
      node = element('div', `markdown-tableScroll ${wide ? 'md-table-wide' : 'markdown-tableFill'}`);
      const table = element('table'); const head = element('thead'); const row = element('tr');
      token.header.forEach(cell => { const th = element('th'); th.append(inline(cell.tokens)); row.append(th); });
      head.append(row); table.append(head); const body = element('tbody');
      for (const cells of token.rows) { const tr = element('tr'); cells.forEach(cell => { const td = element('td'); td.append(inline(cell.tokens)); tr.append(td); }); body.append(tr); }
      table.append(body); node.append(table); break;
    }
    case 'space': node = document.createTextNode(''); break;
    default: node = element('p', '', token.text ?? token.raw ?? '');
  }
  return node;
}

/** @param {HTMLElement} host @param {string} text @param {boolean} compact @param {boolean} streaming @param {MarkdownFiles} [knownFiles] */
export function renderMarkdown(host, text, compact = false, streaming = false, knownFiles) {
  if (!copyHosts.has(host)) { host.addEventListener('copy', /** @param {ClipboardEvent} event */ (event) => copyKatexAsTex(event, host)); copyHosts.add(host); }
  host.toggleAttribute('data-text-interaction-source', !streaming);
  host.classList.add('markdown-markdown');
  host.classList.toggle('markdown-compact', compact);
  const saved = renderStates.get(host);
  const fileKey = knownFiles?.paths.length ? JSON.stringify(knownFiles) : '';
  if (saved?.text === text && saved.streaming === streaming && saved.fileKey === fileKey) return;
  const parsed = marked.lexer(text, { ...marked.defaults, gfm: true, breaks: false });
  const tokens = parsed.filter(token => token.type !== 'space');
  /** @type {Map<string,string>} */ const definitions = new Map([]);
  /** @type {Map<string,Footnote>} */ const notes = new Map([]);
  marked.walkTokens(tokens, token => { if (token.type === 'footnoteDefinition') definitions.set(token.label, token.text); });
  marked.walkTokens(tokens, token => {
    if (token.type !== 'footnoteReference') return;
    const value = definitions.get(token.label);
    if (value === undefined) return;
    const note = notes.get(token.label) ?? { number: notes.size + 1, text: value, count: 0 };
    notes.set(token.label, note);
    token.occurrence = ++note.count;
  });
  const prefix = saved?.prefix ?? `howhow-md-${++documentSerial}`;
  const signature = JSON.stringify([[...notes], parsed.links, streaming, fileKey]);
  const previous = saved?.signature === signature ? saved.entries : [];
  if (saved && !previous.length && saved.entries.length) host.replaceChildren();
  context = { notes, prefix, streaming, knownFiles };
  /** @type {RenderEntry[]} */ const next = [];
  tokens.forEach((token, index) => {
    const old = previous[index];
    if (old?.raw === token.raw && old.type === token.type) { next.push(old); return; }
    /** @type {HTMLElement | Text} */
    let node;
    const code = old?.node instanceof HTMLElement ? old.node.querySelector('code') : null;
    if (old?.type === 'code' && token.type === 'code' && old.lang === token.lang && code) {
      node = old.node;
      if (!code.children.length) setText(code, token.text.replace(/\n$/, ''));
      highlightCode(code, token.text.replace(/\n$/, ''), token.lang);
    } else {
      node = block(token);
      if (old) old.node.replaceWith(node);
      else host.append(node);
    }
    next.push({ raw: token.raw, type: token.type, lang: token.type === 'code' ? token.lang : undefined, node });
  });
  previous.slice(next.length).forEach(item => item.node.remove());
  if (notes.size) {
    if (saved?.signature === signature && saved.footnotes) {
      host.append(saved.footnotes);
      renderStates.set(host, { entries: next, prefix, signature, footnotes: saved.footnotes, text, streaming, fileKey }); return;
    }
    const footnotes = element('section', 'markdown-footnotes'); footnotes.ariaLabel = '脚注';
    const list = element('ol'); footnotes.append(list);
    for (const note of notes.values()) {
      const item = element('li'); item.id = `${prefix}-note-${note.number}`;
      for (const token of marked.lexer(note.text, marked.defaults)) item.append(block(token));
      for (let index = 1; index <= note.count; index++) {
        const back = element('a', 'markdown-footnoteBack', index === 1 ? '↩' : `↩${index}`);
        back.href = `#${prefix}-ref-${note.number}-${index}`; back.ariaLabel = `返回脚注 ${note.number} 引用 ${index}`;
        back.addEventListener('click', event => { event.preventDefault(); document.getElementById(back.hash.slice(1))?.scrollIntoView({ block: 'nearest' }); }); item.append(back);
      }
      list.append(item);
    }
    saved?.footnotes?.remove(); host.append(footnotes);
    renderStates.set(host, { entries: next, prefix, signature, footnotes, text, streaming, fileKey });
  } else { saved?.footnotes?.remove(); renderStates.set(host, { entries: next, prefix, signature, text, streaming, fileKey }); }
}

// Files are literal code. Their contents never pass through a Markdown fence parser.
/** @param {HTMLElement} host @param {string} text @param {string} [language] */
export function renderCode(host, text, language) {
  host.classList.add('markdown-markdown');
  renderStates.delete(host);
  host.replaceChildren(codeBlock({text:text+'\n',lang:language}, true));
}
