/** Read nested object declarations without ending at their first brace.
 * @param {string} source @param {number} start */
function typeExpression(source, start) {
 let depth = 1, end = start;
 const tokens = /'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`|[{}]/g;
 tokens.lastIndex = start;
 for (let token = tokens.exec(source); token; token = tokens.exec(source)) {
  if (token[0] === '{') depth++;
  if (token[0] === '}') depth--;
  if (depth === 0) { end = token.index; break; }
 }
 return source.slice(start, end);
}

/** @param {string} source */
export function hasDynamicJSDoc(source) {
 for (const comment of source.matchAll(/\/\*\*[\s\S]*?\*\//g)) {
  const body = comment[0].replace(/\r?\n[\t ]*\*(?!\/)[\t ]?/g, '\n');
  for (const tag of body.matchAll(/@(?:type|typedef|param|returns?|callback|satisfies|template|property|extends|this|arg|argument|prop|augments|implements)\s*\{/g)) {
   const expression = typeExpression(body, tag.index + tag[0].length);
   if (dynamicExpression(expression)) return true;
  }
 }
 return false;
}

/** @param {string} expression */
function dynamicExpression(expression) {
 /** @type {string[]} */
 const tokens = expression.match(/'(?:\\.|[^'\\])*'|"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`|\b[a-zA-Z_$][\w$]*\b|\*/g) || [];
 if (tokens.includes('any') || tokens.includes('*')) return true;
 for (const token of tokens.filter(value => value.startsWith('`'))) {
  for (const interpolation of token.matchAll(/\$\{/g)) {
   if (dynamicExpression(typeExpression(token, interpolation.index + 2))) return true;
  }
 }
 return false;
}
