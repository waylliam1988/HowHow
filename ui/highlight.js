import { errorMessage } from './validation.js';
import { tip } from './popups.js';
import { createHighlighterCoreSync, createCssVariablesTheme } from './assets/shiki/core.mjs';
import { createJavaScriptRegexEngine, defaultJavaScriptRegexConstructor } from './assets/shiki/engine.mjs';
import { element } from './dom.js';

/** @type {Record<string, () => Promise<{default: unknown}>>} */
const grammars = {
  typescript: () => import('./assets/shiki/typescript.mjs'), json: () => import('./assets/shiki/json.mjs'),
  shellscript: () => import('./assets/shiki/shellscript.mjs'), rust: () => import('./assets/shiki/rust.mjs'),
  python: () => import('./assets/shiki/python.mjs'), powershell: () => import('./assets/shiki/powershell.mjs'),
  css: () => import('./assets/shiki/css.mjs'), html: () => import('./assets/shiki/html.mjs'),
  yaml: () => import('./assets/shiki/yaml.mjs'), toml: () => import('./assets/shiki/toml.mjs'),
  markdown: () => import('./assets/shiki/markdown.mjs'), sql: () => import('./assets/shiki/sql.mjs'),
};
/** @type {Record<string,string>} */
const aliases = { js: 'typescript', ts: 'typescript', javascript: 'typescript', jsx: 'typescript', tsx: 'typescript',
  rs: 'rust', py: 'python', ps1: 'powershell', pwsh: 'powershell', sh: 'shellscript', bash: 'shellscript',
  yml: 'yaml', md: 'markdown', htm: 'html' };
const theme = createCssVariablesTheme({ name: 'css-variables', variablePrefix: '--shiki-', fontStyle: true });
const engine = createJavaScriptRegexEngine({ forgiving: true,
  regexConstructor: pattern => defaultJavaScriptRegexConstructor(pattern, { lazyCompileLength: Infinity }) });
const highlighter = createHighlighterCoreSync({ themes: [theme], langs: [], engine });
/** @type {Map<string,Promise<void>>} */
const loading = new Map([]);
/** @type {WeakMap<HTMLElement,{text:string,hint:string|undefined}>} */
const requests = new WeakMap([]);

export function languageForHint(hint = '') {
  const name = hint.toLowerCase().split(/[ \t]/, 1)[0] ?? '';
  const language = aliases[name] ?? name;
  return Object.hasOwn(grammars, language) ? language : undefined;
}

/**
 * @param {string} text
 * @param {string | undefined} hint
 */
export async function highlightTokens(text, hint) {
  const lang = languageForHint(hint);
  const grammar = lang ? grammars[lang] : undefined;
  if (!lang || !grammar) return undefined;
  if (!loading.has(lang)) loading.set(lang, grammar().then(module => highlighter.loadLanguageSync(module.default)));
  await loading.get(lang);
  return highlighter.codeToTokens(text, { lang, theme: 'css-variables', tokenizeTimeLimit: 0, tokenizeMaxLineLength: 1000 }).tokens;
}

/** @param {{ content: string; color?: string; fontStyle?: number; }[]} tokens */
export function tokenSpans(tokens) {
  const fragment = document.createDocumentFragment();
  for (const token of tokens) {
    const span = element('span', '', token.content);
    if (token.color) span.style.color = token.color;
    if ((token.fontStyle ?? 0) & 1) span.style.fontStyle = 'italic';
    if ((token.fontStyle ?? 0) & 2) span.style.fontWeight = 'bold';
    if ((token.fontStyle ?? 0) & 4) span.style.textDecoration = 'underline';
    fragment.append(span);
  }
  return fragment;
}

/** @param {HTMLElement} host @param {string} text @param {string} [hint] */
export function highlightCode(host, text, hint) {
  const current = { text, hint }; requests.set(host, current);
  void highlightTokens(text, hint).then(lines => {
    if (!lines || requests.get(host) !== current || !host.isConnected) return;
    // Mirror Shiki's settled <pre> attributes as well as its token spans.
    const pre = host.closest('pre');
    if (pre) {
      pre.className = 'shiki css-variables';
      pre.style.backgroundColor = 'var(--shiki-background)';
      pre.style.color = 'var(--shiki-foreground)';
      pre.tabIndex = 0;
    }
    const oldLines = [...host.children];
    lines.forEach((sourceTokens, index) => {
      // Match Shiki's codeToHtml whitespace merging while keeping an explicit, safe DOM renderer.
      /** @type {import('./assets/shiki/core.mjs').Token[]} */
      const tokens = [];
      let whitespace = '';
      for (const token of sourceTokens) {
        if (token.content.trim() === '') whitespace += token.content;
        else { tokens.push({ ...token, content: whitespace + token.content }); whitespace = ''; }
      }
      if (whitespace) {
        const last = tokens.at(-1);
        if (last) last.content += whitespace;
        else tokens.push({ content: whitespace });
      }
      const signature = JSON.stringify(tokens);
      let line = oldLines[index];
      if (!(line instanceof HTMLElement)) { line = element('span', 'line'); if (index > 0) host.append(document.createTextNode('\n')); host.append(line); }
      if (!(line instanceof HTMLElement)) return;
      if (line.dataset.tokens !== signature) { line.replaceChildren(tokenSpans(tokens)); line.dataset.tokens = signature; }
    });
    // The first pass replaces the plain fallback; later passes keep unchanged completed lines.
    for (const node of [...host.childNodes]) if (node.nodeType === Node.TEXT_NODE && node.textContent !== '\n') node.remove();
    oldLines.slice(lines.length).forEach(line => { if (line.previousSibling?.nodeType === Node.TEXT_NODE) line.previousSibling.remove(); line.remove(); });
  }).catch(/** @param {unknown} error */ (error) => { tip(host, `语法高亮失败，原文仍可查看：${errorMessage(error)}`); });
}
