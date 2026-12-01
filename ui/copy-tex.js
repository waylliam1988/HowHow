const formulaSelector = '[data-math-source]';

/** @param {Node} node */
function equationBoundary(node) {
  const element = node instanceof Element ? node : node.parentElement;
  const formula = element?.closest(formulaSelector);
  return formula?.closest('.katex-display') ?? formula;
}

/** @param {Element} root */
function mathSelection(root) {
  const doc = root.ownerDocument;
  const selection = doc.getSelection();
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return;
  const range = selection.getRangeAt(0).cloneRange();
  if (!root.contains(range.commonAncestorContainer)) return;

  // A partial selection of a formula still copies the whole equation.
  const start = equationBoundary(range.startContainer);
  const end = equationBoundary(range.endContainer);
  if (start) range.setStartBefore(start);
  if (end) range.setEndAfter(end);

  const fragment = range.cloneContents();
  const formulas = fragment.querySelectorAll(formulaSelector);
  if (!formulas.length) return;
  for (const formula of formulas) formula.replaceWith(formula.getAttribute('data-math-source') ?? '');

  // innerText preserves the browser's line breaks for selected block elements.
  const preview = doc.createElement('div');
  preview.style.cssText = 'position:fixed;left:-100000px;top:0;pointer-events:none';
  preview.append(fragment);
  root.append(preview);
  try {
    return { text: preview.innerText, html: preview.innerHTML };
  } finally {
    preview.remove();
  }
}

/** @param {Element} root */
export function selectedText(root) {
  return mathSelection(root)?.text ?? root.ownerDocument.getSelection()?.toString() ?? '';
}

/** @param {ClipboardEvent} event @param {Element} root */
export function copyKatexAsTex(event, root) {
  if (event.defaultPrevented || !event.clipboardData) return;
  const copied = mathSelection(root);
  if (!copied) return;
  event.clipboardData.setData('text/plain', copied.text);
  event.clipboardData.setData('text/html', copied.html);
  event.preventDefault();
}
