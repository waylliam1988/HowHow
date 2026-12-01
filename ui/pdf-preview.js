/** @typedef {import('./assets/pdfjs/pdf.mjs').Page} PdfPage */
/** @typedef {{index:number,root:HTMLDivElement,natural:ReturnType<PdfPage['getViewport']>,
 * page:PdfPage|undefined,revision:number,render?:import('./assets/pdfjs/pdf.mjs').RenderTask}} PageEntry */
import { errorMessage } from './validation.js';
import { element } from './dom.js';

/** @param {typeof import('./assets/pdfjs/pdf.mjs')} pdf @param {Blob} blob @param {HTMLElement} body @param {HTMLElement} scroller */
export async function createPdfPreview(pdf, blob, body, scroller) {
  const loading = pdf.getDocument({
    data: new Uint8Array(await blob.arrayBuffer()), isEvalSupported: false,
    useSystemFonts: true, enableXfa: false,
  });
  try {
    const document = await loading.promise;
    const first = await document.getPage(1);
    const sizes = first.getViewport({ scale: 1 });
    let zoom = 'fit';
    let revision = 0;
    let disposed = false;
    let width = 0;
    /** @type {Set<PageEntry>} */ const nearby = new Set([]);
    /** @type {PageEntry[]} */
    const pages = Array.from({ length: document.numPages }, (/** @type {unknown} */ _, index) => {
      const root = element('div', 'howhow-pdf-page');
      root.ariaLabel = '第 ' + (index + 1) + ' 页';
      return { index, root, natural: sizes, page: index === 0 ? first : undefined, revision: -1 };
    });
    body.classList.add('howhow-pdf-pages');
    body.replaceChildren(...pages.map(page => page.root));

    /** @param {PageEntry} entry */
    function layout(entry) {
      const natural = entry.natural;
      const scale = zoom === 'fit' ? Math.max(.1, (scroller.clientWidth - 28) / natural.width) : Number(zoom) / 100;
      entry.root.style.width = natural.width * scale + 'px';
      entry.root.style.height = natural.height * scale + 'px';
      return scale;
    }

    /** @param {PageEntry} entry */
    async function paint(entry) {
      if (disposed || entry.revision === revision) return;
      const current = revision;
      entry.revision = current;
      entry.render?.cancel();
      const page = entry.page ?? await document.getPage(entry.index + 1);
      if (disposed || entry.revision !== current) return;
      entry.page = page;
      entry.natural = page.getViewport({ scale: 1 });
      const viewport = page.getViewport({ scale: layout(entry) });
      const canvas = element('canvas');
      const ratio = Math.min(devicePixelRatio || 1, Math.sqrt(16_000_000 / (viewport.width * viewport.height)));
      canvas.width = viewport.width * ratio;
      canvas.height = viewport.height * ratio;
      const canvasContext = canvas.getContext('2d');
      if (!canvasContext) throw new Error('无法绘制 PDF 页面。');
      const task = page.render({
        canvasContext, viewport,
        transform: ratio === 1 ? null : [ratio, 0, 0, ratio, 0, 0],
      });
      entry.render = task;
      await task.promise;
      if (disposed || entry.revision !== current) return;
      const text = element('div', 'howhow-pdf-text');
      const content = await page.getTextContent();
      for (const item of content.items) {
        if (!item.str) continue;
        const matrix = pdf.Util.transform(viewport.transform, item.transform);
        const size = Math.hypot(matrix[2], matrix[3]);
        const span = element('span', '', item.str);
        span.style.left = matrix[4] + 'px';
        span.style.top = matrix[5] - size + 'px';
        span.style.fontSize = size + 'px';
        span.style.transform = 'rotate(' + Math.atan2(matrix[1], matrix[0]) + 'rad)';
        text.append(span);
      }
      if (disposed || entry.revision !== current) return;
      entry.root.replaceChildren(canvas, text);
    }

    /** @param {PageEntry} entry */
    function render(entry) {
      void paint(entry).catch(/** @param {unknown} error */ (error) => {
        if (!disposed && !(error instanceof Error && error.name === 'RenderingCancelledException') && nearby.has(entry)) {
          entry.root.replaceChildren(element('p', 'dialog-error', errorMessage(error)));
        }
      });
    }

    const byElement = new Map(pages.map(page => [page.root, page]));
    const intersection = new IntersectionObserver(changes => {
      for (const change of changes) {
        const entry = change.target instanceof HTMLDivElement ? byElement.get(change.target) : undefined;
        if (!entry) continue;
        if (change.isIntersecting) {
          nearby.add(entry);
          render(entry);
        } else {
          nearby.delete(entry);
          entry.revision = -1;
          entry.render?.cancel();
          entry.root.replaceChildren();
          entry.page?.cleanup();
        }
      }
    }, { root: scroller, rootMargin: '350px 0px' });

    /** @param {string} value @param {MouseEvent} [anchor] */
    function relayout(value, anchor) {
      revision++;
      const surface = scroller.getBoundingClientRect();
      const x = anchor?.clientX ?? surface.left + scroller.clientWidth / 2;
      const y = anchor?.clientY ?? surface.top + scroller.clientHeight / 2;
      const page = [...nearby].find(entry => {
        const rect = entry.root.getBoundingClientRect();
        return y >= rect.top && y <= rect.bottom;
      });
      const old = page?.root.getBoundingClientRect();
      zoom = value;
      pages.forEach(layout);
      if (page && old?.width && old.height) {
        const rect = page.root.getBoundingClientRect();
        scroller.scrollLeft += rect.left + (x - old.left) * rect.width / old.width - x;
        scroller.scrollTop += rect.top + (y - old.top) * rect.height / old.height - y;
      }
      nearby.forEach(render);
    }

    pages.forEach(entry => { layout(entry); intersection.observe(entry.root); });
    const resize = new ResizeObserver(() => {
      const current = scroller.clientWidth;
      if (current && width !== current && zoom === 'fit') relayout(zoom);
      width = current;
    });
    resize.observe(scroller);
    return {
      zoom: relayout,
      dispose() {
        disposed = true;
        resize.disconnect();
        intersection.disconnect();
        for (const entry of nearby) entry.render?.cancel();
        void loading.destroy();
      },
    };
  } catch (error) {
    await loading.destroy();
    throw error;
  }
}
