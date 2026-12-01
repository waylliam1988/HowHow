/** @typedef {[string, string | number]} StatRow */
/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').Run} Run */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { element, icon } from './dom.js';
import { tip } from './popups.js';
import { request } from './api.js';
import { preferences } from './preferences.js';

/** @param {string} label @param {StatRow[] | (() => StatRow[] | Promise<StatRow[]>)} rows */
export function statButton(label, rows, glyph = 'database-outline', titleLabel = label, titleValue = '') {
  const wrap = element('span', 'usage-root'); const button = element('button', 'usage-trigger'); button.type = 'button'; button.ariaLabel = label; button.ariaHasPopup = 'dialog'; button.ariaExpanded = 'false';
  button.append(icon(glyph, 15), element('span', 'usage-label', label)); wrap.append(button); tip(button, label);
  button.addEventListener('click', async () => {
    const previous = document.querySelector('[data-stat-panel]:popover-open');
    if (previous instanceof HTMLElement) previous.hidePopover();
    if (button.ariaExpanded === 'true') { button.ariaExpanded = 'false'; return; }
    const panel = element('div', 'stat-panel'); panel.role = 'dialog'; panel.tabIndex = -1; panel.ariaLabel = titleLabel; panel.dataset.statPanel = ''; panel.popover = 'auto';
    const title = element('div', 'stat-title');
    const caption = element('span', 'performance-titleLabel', titleLabel);
    if (titleValue) {
      panel.classList.add('performance-panel');
      caption.prepend(icon(glyph, 14));
      title.append(caption, element('span', 'performance-titleValue', titleValue));
    } else title.append(caption);
    const body = element('dl', 'stat-details'); panel.append(title, body); document.body.append(panel);
    panel.style.cssText = 'bottom:auto;right:auto;position:fixed;align-self:auto;justify-self:auto;margin:0';
    panel.addEventListener('toggle', () => { button.ariaExpanded = String(panel.matches(':popover-open')); if (!panel.matches(':popover-open')) panel.remove(); });
    panel.showPopover(); button.ariaExpanded = 'true';
    const position = () => { const box = button.getBoundingClientRect(); const rect = panel.getBoundingClientRect(); panel.style.left = `${Math.max(12, Math.min(box.left, innerWidth - rect.width - 12))}px`; panel.style.top = `${Math.max(12, box.top - rect.height - 8)}px`; };
    body.textContent = '正在读取…'; position();
    try { const values = typeof rows === 'function' ? await rows() : rows; if (!panel.isConnected) return; body.replaceChildren(); for (const [key, value] of values) body.append(element('dt', '', key), element('dd', '', value)); }
    catch (error) { body.textContent = errorMessage(error); }
    position(); panel.focus({ preventScroll: true });
    panel.addEventListener('keydown', event => { if (event.key === 'Escape') button.focus({ preventScroll: true }); });
  }); return wrap;
}

/** @param {Session} snapshot @param {Run} run */
export function turnUsage(snapshot, run) {
  if (preferences().performanceUsage === "compact") return;
  const usages = snapshot.messages.flatMap(message => message.run_id === run.id && message.role === 'assistant' && message.usage ? [message.usage] : []);
  if (!usages.length) return;
  const count = /** @param {'prompt_tokens' | 'completion_tokens'} name */ (name) => usages.reduce((sum, usage) => sum + (Number(usage[name]) || 0), 0);
  const input = count('prompt_tokens'); const output = count('completion_tokens');
  const cached = usages.reduce((sum, usage) => sum + (Number(usage.prompt_tokens_details?.cached_tokens) || 0), 0);
  const reasoning = usages.reduce((sum, usage) => sum + (Number(usage.completion_tokens_details?.reasoning_tokens) || 0), 0);
  /** @type {StatRow[]} */
  const rows = [['模型', snapshot.model_name ?? run.connection.model], ['输入 token', input.toLocaleString()], ['输出 token', output.toLocaleString()], ['模型请求', usages.length]];
  if (cached) rows.push(['缓存命中 token', cached.toLocaleString()]); if (reasoning) rows.push(['其中思考 token', reasoning.toLocaleString()]);
  return statButton(`${(input + output).toLocaleString()} token`, rows);
}

/** @param {HTMLElement} host @param {() => Session | null} getSession */
export function createContextMeter(host, getSession) {
  /** @type {string | undefined} */
  let signature;
  /** @type {HTMLDivElement | undefined} */
  let panel;
  /** @type {HTMLButtonElement | undefined} */
  let trigger;
  /** @type {string | undefined} */ let shownSession;
  function close(){panel?.remove();panel=undefined;if(trigger)trigger.ariaExpanded='false';}
  const compact=/** @param {number} value */ (value)=>value>=1000000?`${Math.round(value/100000)/10}M`:value>=1000?`${Math.round(value/100)/10}K`:String(value);
  return {
    /** @param {Session | null} snapshot */
    update(snapshot) {
    if(shownSession!==snapshot?.id){close();shownSession=snapshot?.id;signature=undefined;}
    const budget=snapshot?.runs.at(-1)?.budget;if(!budget){host.replaceChildren();signature=undefined;close();return;}
    const next=JSON.stringify(budget);if(signature===next)return;signature=next;
    const percent=Math.min(100,Math.round(100*budget.input_tokens/budget.capacity));
    const wrap=element('span','meter-root');trigger=element('button','meter-trigger');trigger.type='button';trigger.ariaLabel=`上下文已用 ${percent}%`;trigger.ariaHasPopup='dialog';trigger.ariaExpanded=String(!!panel);tip(trigger,trigger.ariaLabel,'','top');
    const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');svg.setAttribute('viewBox','0 0 14 14');svg.setAttribute('width','14');svg.setAttribute('height','14');svg.setAttribute('aria-hidden','true');
    for(const role of ['track','fill']){const circle=document.createElementNS(svg.namespaceURI,'circle');circle.classList.add(`meter-${role}`);circle.setAttribute('cx','7');circle.setAttribute('cy','7');circle.setAttribute('r','5.5');if(role==='fill'){circle.setAttribute('stroke-dasharray',`${2*Math.PI*5.5*percent/100} ${2*Math.PI*5.5}`);circle.setAttribute('transform','rotate(-90 7 7)');}svg.append(circle);}trigger.append(svg,element('span','',`${percent}%`));wrap.append(trigger);host.replaceChildren(wrap);
    trigger.addEventListener('click',async()=>{
      if(panel)return close();const session=getSession();const button=trigger;if(!session||!button)return;const anchor=button;const own=element('div','meter-panel');panel=own;own.role='dialog';own.ariaLabel='上下文占用';own.popover='auto';own.tabIndex=-1;document.body.append(own);own.showPopover();anchor.ariaExpanded='true';
      const header=element('div','meter-header');header.append(element('span','meter-headline','上下文已用'),element('span','meter-percent',`${percent}%`),element('span','meter-figures',`~${compact(budget.input_tokens)} / ${compact(budget.capacity)}`));const bar=element('div','meter-bar');const rows=element('div','meter-rows');own.append(header,bar,rows);
      function position(){const rect=anchor.getBoundingClientRect(),box=own.getBoundingClientRect();own.style.cssText=`position:fixed;inset:auto;margin:0;left:${Math.max(12,Math.min(rect.left,innerWidth-box.width-12))}px;top:${Math.max(12,rect.top-box.height-8)}px`;}
      rows.textContent='正在读取…';position();own.addEventListener('toggle',()=>{if(!own.matches(':popover-open')){if(panel===own)close();else own.remove();}});
      try{const data=await request(wire.context, `/api/sessions/${session.id}/context`);if(panel!==own)return;rows.replaceChildren();const total=data.system+data.tools+data.messages;for(const [key,label,color]of /** @type {const} */ ([['system','系统提示','System'],['tools','工具定义','Tools'],['messages','对话','Messages']])){const segment=element('div',`meter-segment meter-color${color}`);segment.style.width=`${total?percent*data[key]/total:0}%`;bar.append(segment);const row=element('div','meter-row');row.append(element('span',`meter-swatch meter-color${color}`),element('span','meter-label',label),element('span','meter-value',`~${compact(data[key])}`));rows.append(row);}rows.append(element('p','detail-metadata',`整理触发线 ${budget.trigger.toLocaleString()} token（${Math.round(100 * budget.trigger / budget.capacity)}%）。回复预留 ${budget.output_reserve}，安全预留 ${budget.safety_margin}。分类为估算。`));}catch(error){rows.textContent=errorMessage(error);}position();own.focus({preventScroll:true});
    });
  }};
}

/** @param {number} value */
function shortTokens(value) {
  for (const [unit, size] of /** @type {const} */ ([['M', 1e6], ['K', 1e3]])) {
    if (value >= size) return String(Math.round(value / size * 10) / 10) + unit;
  }
  return String(value);
}

/** @param {number} hits @param {number} total */
export function cachePercent(hits, total) {
  if (!total) return null;
  if (hits >= total) return '100';
  const rate = hits / total * 100;
  for (let decimals = 0; decimals <= 14; decimals++) {
    const value = +rate.toFixed(decimals);
    if (value < 100) return String(value);
  }
  return '99.99999999999999';
}

/** @param {number} ms */
const timeText = ms => ms < 60_000 ? (Math.round(ms / 100) / 10) + ' 秒'
  : Math.floor(ms / 60_000) + ' 分 ' + Math.floor(ms / 1000) % 60 + ' 秒';

/** @param {HTMLElement} host */
export function createPerformanceDock(host) {
  /** @type {import('../types/contracts.js').Performance | undefined} */ let data;
  /** @type {string | undefined} */ let id;
  /** @type {string | undefined} */ let signature;
  /** @type {AbortController | undefined} */ let pending;
  /** @type {number} */ let scheduled = 0;

  /** @param {'activity'|'usage'} name @param {string} label @param {string} glyph @param {StatRow[]} [rows] @param {string} [title] @param {string} [value] */
  function pill(name, label, glyph, rows, title, value) {
    if (rows?.length) {
      const node = statButton(label, rows, glyph, title, value);
      node.dataset.composerStat = name;
      return node;
    }
    const node = element('span', 'usage-root performance-plain');
    node.dataset.composerStat = name;
    node.append(icon(glyph, 15), element('span', 'usage-label', label));
    tip(node, label);
    return node;
  }

  function paint() {
    host.replaceChildren();
    if (!data) return;
    const compact = preferences().performanceUsage === 'compact';
    const speed = data.decode_ms > 0 ? (Math.round(data.decode_tokens * 10000 / data.decode_ms) / 10) + ' tok/s' : null;
    const cache = cachePercent(data.metered_hits, data.metered_input);
    const hit = cache === null ? null : '缓存命中 ' + cache + '%';
    if (compact) {
      if (speed) host.append(pill('activity', speed, 'gauge-outline'));
      if (hit) host.append(pill('usage', hit, 'database-outline'));
      return;
    }
    if (data.steps) {
      const counts = data.turns + ' 轮 ' + data.steps + ' 步';
      /** @type {StatRow[]} */ const rows = [];
      if (data.model_ms) rows.push(['模型用时', timeText(data.model_ms)]);
      if (data.tool_ms) rows.push(['工具调用用时', timeText(data.tool_ms)]);
      if (data.first_token_steps) rows.push(['首 token 平均（TTFT）', timeText(data.first_token_ms / data.first_token_steps)]);
      if (speed) rows.push(['输出速度（TPS）', speed]);
      host.append(pill('activity', [counts, speed].filter(Boolean).join(' · '), 'gauge-outline', rows, '会话统计', counts));
    }
    const total = data.uncached_input + data.cached_input + data.cache_write + data.output;
    if (!total) return;
    /** @type {StatRow[]} */ const rows = [];
    if (hit) rows.push(['缓存命中', cache + '%']);
    if (hit) {
      rows.push(['未缓存输入', (data.uncached_input - data.unmetered_input).toLocaleString()]);
      rows.push(['缓存读取', data.cached_input.toLocaleString()]);
    }
    if (data.unmetered_input) rows.push(['缓存状态未回报的输入', data.unmetered_input.toLocaleString()]);
    if (data.cache_write) rows.push(['缓存写入', data.cache_write.toLocaleString()]);
    rows.push(['输出', data.output.toLocaleString()]);
    host.append(pill('usage', [shortTokens(total) + ' tok', hit].filter(Boolean).join(' · '), 'database-outline', rows, '用量统计', total.toLocaleString() + ' tok'));
  }

  window.addEventListener('howhow-preferences', paint);
  return {
    /** @param {Session | null} session */
    update(session) {
      if (id !== session?.id) {
        pending?.abort();
        data = undefined;
        signature = undefined;
        id = session?.id;
        paint();
      }
      if (!session) { clearTimeout(scheduled); return; }
      const run = session.runs.at(-1);
      const last = session.messages.at(-1);
      const next = JSON.stringify([run?.id, run?.state, last?.id, last?.finish_reason,
        last?.blocks.filter(block => block.kind === 'tool').map(block => [block.id, block.state])]);
      if (next === signature) return;
      signature = next;
      clearTimeout(scheduled);
      scheduled = window.setTimeout(async () => {
        pending?.abort();
        const controller = new AbortController();
        pending = controller;
        try {
          const result = await request(wire.performance, '/api/sessions/' + session.id + '/performance', { signal: controller.signal });
          if (pending === controller && session.id === id && JSON.stringify(data) !== JSON.stringify(result)) {
            data = result;
            paint();
          }
        } catch { /* The next session update retries. */ }
      }, 100);
    },
  };
}
