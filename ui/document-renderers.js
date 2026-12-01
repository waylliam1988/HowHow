/** @typedef {import('../types/platform.js').SheetLibrary} SheetLibrary */
import * as wire from './contracts.js';
import { element, requiredElement } from './dom.js';
import { iconButton } from './popups.js';
import { createPdfPreview } from './pdf-preview.js';
import { showWorkbook } from './workbook-preview.js';
import { request, requestResource } from './api.js';

/** @type {Promise<SheetLibrary> | undefined} */
let sheetLibrary;
async function sheets() {
  if (!sheetLibrary) sheetLibrary = new Promise((resolve,reject)=>{const script=document.createElement('script');script.src='/assets/sheetjs/xlsx.full.min.js';script.onload = () => {
    if (window.XLSX) resolve(window.XLSX);
    else { sheetLibrary = undefined; reject(new Error('表格查看器不可用。')); }
  };script.onerror=()=>{sheetLibrary=undefined;reject(new Error('表格查看器加载失败，请重试。'));};document.head.append(script);});
  return sheetLibrary;
}
async function pdfLibrary() {
  const pdf=await import('./assets/pdfjs/pdf.mjs');pdf.GlobalWorkerOptions.workerSrc='/assets/pdfjs/pdf.worker.mjs';return pdf;
}
/** @param {Blob} blob @param {string} name */
export async function documentText(blob,name) {
  if (/\.pdf$/i.test(name)) {
    const pdf=await pdfLibrary();const loading=pdf.getDocument({data:new Uint8Array(await blob.arrayBuffer()),isEvalSupported:false,useSystemFonts:true,enableXfa:false});const document=await loading.promise;
    try {
      /** @type {string[]} */
      const parts=[];let length=0;for(let index=1;index<=Math.min(100,document.numPages)&&length<64*1024;index++){const page=await document.getPage(index);const content=await page.getTextContent();const text=content.items.map(item=>item.str??'').join(' ');parts.push(`第 ${index} 页\n${text}`);length+=text.length;}return parts.join('\n').slice(0,64*1024);}finally{await loading.destroy();}
  }
  if (/\.(xlsx?|ods|csv|tsv)$/i.test(name)) {
    const xlsx=await sheets();const workbook=xlsx.read(await blob.arrayBuffer(),{type:'array',sheetRows:1000});return workbook.SheetNames.map(name => {
      const sheet = workbook.Sheets[name];
      return sheet ? `工作表 ${name}\n${xlsx.utils.sheet_to_csv(sheet)}` : '';
    }).join('\n').slice(0, 64 * 1024);
  }
  return await blob.text();
}

/**
 * @param {HTMLDivElement} host
 * @param {string} text
 */
export function renderHtmlPreview(host, text) {
  const detached = document.createElement('template');
  detached.innerHTML = text;
  for (const node of detached.content.querySelectorAll('script, noscript, meta, base, link, iframe, frame, object, embed, svg, form, template')) node.remove();
  for (const node of detached.content.querySelectorAll('*')) {
    for (const attribute of [...node.attributes]) {
      if (/^on|^(?:href|xlink:href|srcset|ping|formaction|action|background|srcdoc)$/i.test(attribute.name)
          || (attribute.name === 'src' && !/^data:image\/(?:png|jpe?g|webp|gif|bmp);base64,/i.test(attribute.value))) {
        node.removeAttribute(attribute.name);
      }
    }
  }
  const frame = element('iframe', 'howhow-html-preview');
  frame.title = 'HTML 预览';
  frame.setAttribute('sandbox', '');
  frame.srcdoc = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">${detached.innerHTML}`;
  host.replaceChildren(frame);
}

/**
 * @param {HTMLDivElement} host
 * @param {string} session
 * @param {string | string[]} path
 * @param {AbortSignal} signal
 */
export async function renderInteractiveHtml(host, session, path, signal) {
  const route = '/api/sessions/' + session + '/resource';
  const documentResponse = await requestResource(route, { method: 'POST', body: { path }, signal });
  const contents = await documentResponse.arrayBuffer();
  let bytes = contents.byteLength;
  if (bytes > 4 * 1024 * 1024) throw new Error('HTML 预览超过 4 MiB。');
  const text = new TextDecoder('utf-8', { fatal: true }).decode(contents);
  const source = new DOMParser().parseFromString(text, 'text/html');
  for (const node of source.querySelectorAll('iframe, frame, base, meta[http-equiv], object, embed')) node.remove();
  const prefix = path.slice(0, path.lastIndexOf('/') + 1);
  const dependencies = [...source.querySelectorAll('script[src], link[rel=stylesheet]')];
  if (dependencies.length > 32) throw new Error('HTML 依赖超过 32 个。');
  for (const node of dependencies) {
    const script = node.localName === 'script';
    const relative = node.getAttribute(script ? 'src' : 'href');
    if (!relative || /^[/\\]|:/.test(relative) || !new RegExp(script ? '\\.js$' : '\\.css$', 'i').test(relative)) {
      node.remove();
      continue;
    }
    const resolved = new URL(relative, 'https://preview.invalid/' + prefix).pathname.slice(1);
    const response = await requestResource(route, {
      method: 'POST', body: { path: decodeURIComponent(resolved) }, signal,
    });
    const resource = await response.arrayBuffer();
    bytes += resource.byteLength;
    if (resource.byteLength > 1024 * 1024 || bytes > 4 * 1024 * 1024) throw new Error('HTML 依赖超过预览大小限制。');
    const replacement = source.createElement(script ? 'script' : 'style');
    if (node instanceof HTMLScriptElement && node.type) replacement.type = node.type;
    replacement.textContent = new TextDecoder('utf-8', { fatal: true }).decode(resource)
      .replace(script ? /<\/script/gi : /<\/style/gi, match => '<\\' + match.slice(1));
    node.replaceWith(replacement);
  }
  const page = await request(wire.htmlPreview, '/api/html-preview', {
    method: 'POST', body: { html: '<!doctype html>' + source.documentElement.outerHTML }, signal,
  });
  if (signal.aborted) return;
  const frame = element('iframe', 'howhow-html-preview');
  frame.title = 'HTML 交互预览';
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.src = page.url;
  host.replaceChildren(frame);
}

/** @param {HTMLElement} host @param {string} label @param {(zoom:string,anchor?:MouseEvent)=>void} changed */
function zoomControls(host, label, changed) {
  const bar = element('div', 'howhow-preview-zoom');
  const smaller = iconButton('minus-outline', '缩小', 'right-iconButton');
  const larger = iconButton('plus-outline', '放大', 'right-iconButton');
  const select = element('select', 'howhow-setting-select');
  select.ariaLabel = label;
  select.append(new Option('适应宽度', 'fit'));
  for (let level = 25; level <= 400; level += 25) select.append(new Option(`${level}%`, String(level)));
  /** @param {number} delta @param {MouseEvent} [anchor] */
  const step = (delta, anchor) => {
    const current = Number(select.value) || 100;
    select.value = String(Math.min(400, Math.max(25, current + delta)));
    changed(select.value, anchor);
  };
  smaller.addEventListener('click', () => step(-25));
  larger.addEventListener('click', () => step(25));
  select.addEventListener('change', () => changed(select.value));
  bar.append(smaller, select, larger);
  host.append(bar);
  return step;
}

/** @param {HTMLElement} host @param {Blob} blob @param {string} name @param {HTMLElement} scroller */
export async function renderDocument(host, blob, name, scroller) {
  const toolbar = element('div', 'howhow-document-controls');
  const body = element('div', 'howhow-document-pages');
  host.replaceChildren(toolbar, body);
  const download = element('a', 'button-button button-ghost button-sm', '下载');
  const url = URL.createObjectURL(blob);
  download.href = url;
  download.download = name.split('/').at(-1) ?? name;
  toolbar.append(download);
  const events = new AbortController();
  /** @type {(() => void) | undefined} */
  let release;
  try {
    if (/\.(xlsx?|ods|csv|tsv)$/i.test(name)) {
      const xlsx = await sheets();
      const book = xlsx.read(await blob.arrayBuffer(), { type: 'array', sheetRows: 1000, cellStyles: true, bookFiles: /\.xlsx$/i.test(name) });
      release = showWorkbook(xlsx, book, toolbar, body);
    } else {
      /** @type {ReturnType<typeof zoomControls>} */
      let step;
      if (/\.pdf$/i.test(name)) {
        const viewer = await createPdfPreview(await pdfLibrary(), blob, body, scroller);
        release = viewer.dispose;
        step = zoomControls(host, 'PDF 缩放', viewer.zoom);
      } else {
        const image = element('img', 'howhow-document-image');
        image.alt = name;
        image.src = url;
        body.append(image);
        /** @type {{id:number,x:number,y:number,left:number,top:number} | undefined} */
        let pan;
        const canPan = () => image.offsetWidth > scroller.clientWidth || image.offsetHeight > scroller.clientHeight;
        const dragOptions = { signal: events.signal };
        image.addEventListener('pointermove', event => {
          image.dataset.pan = pan ? 'dragging' : canPan() ? 'available' : '';
          if (!pan || pan.id !== event.pointerId) return;
          scroller.scrollLeft = pan.left + pan.x - event.clientX;
          scroller.scrollTop = pan.top + pan.y - event.clientY;
        }, dragOptions);
        image.addEventListener('pointerdown', event => {
          if (event.button !== 0 || !canPan()) return;
          event.preventDefault();
          pan = { id: event.pointerId, x: event.clientX, y: event.clientY, left: scroller.scrollLeft, top: scroller.scrollTop };
          image.dataset.pan = 'dragging';
          image.setPointerCapture(event.pointerId);
        }, dragOptions);
        image.addEventListener('lostpointercapture', () => { pan = undefined; image.dataset.pan = canPan() ? 'available' : ''; }, dragOptions);
        step = zoomControls(host, '图片缩放', (zoom, anchor) => {
          const old = image.getBoundingClientRect();
          const view = scroller.getBoundingClientRect();
          const x = anchor?.clientX ?? view.left + scroller.clientWidth / 2;
          const y = anchor?.clientY ?? view.top + scroller.clientHeight / 2;
          image.style.maxWidth = zoom === 'fit' ? '100%' : 'none';
          image.style.width = zoom === 'fit' ? 'auto' : image.naturalWidth * Number(zoom) / 100 + 'px';
          const next = image.getBoundingClientRect();
          if (old.width && old.height) {
            scroller.scrollLeft += next.left + (x - old.left) * next.width / old.width - x;
            scroller.scrollTop += next.top + (y - old.top) * next.height / old.height - y;
          }
        });
      }
      const zoom = requiredElement('.howhow-preview-zoom', HTMLElement, host);
      scroller.addEventListener('wheel', event => {
        if (!event.ctrlKey || !event.deltaY) return;
        event.preventDefault();
        step(event.deltaY > 0 ? -25 : 25, event);
      }, { passive: false, signal: events.signal });
      /** @type {number | undefined} */
      let hide;
      scroller.addEventListener('pointermove', event => {
        clearTimeout(hide);
        const nearBottom = scroller.getBoundingClientRect().bottom - event.clientY < 72;
        if (nearBottom || (event.target instanceof Node && zoom.contains(event.target))) zoom.dataset.visible = '';
        else hide = setTimeout(() => delete zoom.dataset.visible, 420);
      }, { signal: events.signal });
      scroller.addEventListener('pointerleave', () => {
        clearTimeout(hide);
        hide = setTimeout(() => delete zoom.dataset.visible, 420);
      }, { signal: events.signal });
      events.signal.addEventListener('abort', () => clearTimeout(hide), { once: true });
    }
  } catch (error) {
    events.abort();
    release?.();
    URL.revokeObjectURL(url);
    throw error;
  }
  return {
    dispose() {
      events.abort();
      release?.();
      URL.revokeObjectURL(url);
    },
  };
}
