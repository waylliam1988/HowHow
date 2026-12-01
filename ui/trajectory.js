/** @typedef {import('../types/contracts.js').Session} Session */
/** @typedef {import('../types/contracts.js').TrajectoryRow} TrajectoryRow */
/** @typedef {import('../types/contracts.js').TrajectoryEvent} TrajectoryEvent */
import { errorMessage } from './validation.js';
import * as wire from './contracts.js';
import { request } from './api.js';
import { element, icon, setText } from './dom.js';
import { traceAttachments, traceJson, tracePreview, traceTabs, traceText } from './trajectory-inspector.js';
import { virtualTrajectory } from './trajectory-window.js';
import { iconButton, tip } from './popups.js';
import { uiStorage } from './ui-state.js';

/** @param {(id:string)=>void} openTool */
export function createRequestTrajectory(openTool) {
  const root = element('div', 'howhow-request-trajectory');
  const toolbar = element('div', 'preview-header');
  const refresh = element('button', 'quiet', '刷新请求');
  const duration = element('button','quiet');
  duration.type = 'button';
  duration.ariaLabel = '使用实际时长';
  duration.append(icon('clock-outline',12),document.createTextNode('时长'));
  const durationKey = 'howhow.views.trajectory.duration';
  let timed = uiStorage.getItem(durationKey) === 'true';
  duration.ariaPressed = String(timed);
  const filter = element('input', 'field-input');
  filter.type = 'search';
  filter.ariaLabel = filter.placeholder = '搜索轨迹';
  const allTurns = element('button', 'quiet');
  const allCalls = element('button', 'quiet');
  for (const button of [allTurns,allCalls,refresh]) button.type = 'button';
  toolbar.role = 'toolbar';
  toolbar.ariaLabel = '轨迹显示';
  toolbar.append(duration, allTurns, allCalls, filter, refresh);
  const list = element('div', 'howhow-request-list');
  const earlier = element('button', 'howhow-trace-earlier', '加载更早的历史');
  earlier.type = 'button';
  earlier.hidden = true;
  const loadError = element('p', 'dialog-error');
  loadError.role = 'alert';
  loadError.hidden = true;
  const scrub = element('div', 'howhow-trace-scrub');
  let zoom = 1;
  const laneLabels = element('div','howhow-trace-lanes');
  laneLabels.ariaHidden = 'true';
  for (const label of ['输入','模型','工具']) laneLabels.append(element('span','',label));
  const viewport = element('div', 'howhow-trace-viewport');
  viewport.tabIndex = 0;
  viewport.ariaLabel = '时间线概览，拖动聚焦事件，滚轮缩放，Esc 清除选区';
  const bars = element('div', 'howhow-trace-bars');
  bars.ariaLabel = '轨迹时间线';
  viewport.append(bars);
  scrub.append(laneLabels,viewport);
  const chrome = element('div', 'howhow-trace-chrome');
  chrome.append(toolbar, scrub);
  const split = element('div','howhow-trace-split');
  const scroll = element('div','howhow-trace-ledger');
  const inspector = element('aside','howhow-trace-inspector');
  inspector.ariaLabel = '轨迹记录详情';
  inspector.hidden = true;
  const inspectorHeader = element('div','howhow-trace-inspector-header');
  const inspectorTitle = element('span');
  const inspectorBody = element('div','howhow-trace-inspector-body');
  const close = iconButton('close-outline','关闭轨迹详情','card-action');
  const resize = element('button','howhow-trace-resize');
  resize.type = 'button';
  resize.ariaLabel = '调整轨迹详情宽度';
  inspectorHeader.append(inspectorTitle,close);
  inspector.append(resize,inspectorHeader,inspectorBody);
  scroll.append(earlier,loadError,list);
  split.append(scroll,inspector);
  root.append(chrome,split);
  /** @type {Session | null | undefined} */
  let session;
  /** @type {TrajectoryRow[]} */
  let rows = [];
  /** @type {TrajectoryEvent[]} */
  let standalone = [];
  /** @type {string | null | undefined} */
  let earlierCursor;
  let loadingEarlier = false;
  let loadedEarlier = false;
  /** @type {string | undefined} */
  let active;
  /** @type {AbortController} */
  let controller;
  /** @type {AbortController} */
  let details;
  /** @type {number | undefined} */
  let timer;
  /** @type {[number,number] | undefined} */ let selection;
  /** @type {{x:number,start:number,pan:boolean,left:number,range?:[number,number],moved?:boolean} | undefined} */
  let drag;
  let preventClick = false;
  let start = 0;
  let end = 1;
  /** @type {Map<string,{start:number,end:number}>} */ let spans = new Map([]);
  /** @type {Map<string,{button:HTMLButtonElement,record:TrajectoryEvent}>} */
  const records = new Map([]);
  const windowed = virtualTrajectory(scroll, list);
  let follow = true;
  /** @type {Set<string>} */ const turns = new Set([]);
  /** @type {Set<string>} */ const calls = new Set([]);
  /** @type {Map<string,HTMLButtonElement>} */ const groupButtons = new Map([]);
  /** @type {Map<string,HTMLDivElement>} */ const steps = new Map([]);
  /** @type {Set<string>} */ let matches = new Set([]);
  let query = '';
  let searchTimer = 0;
  /** @type {AbortController | undefined} */ let searchRequest;

  function closeInspector(restoreFocus = false) {
    const row = nodes.get(active ?? '')?.button ?? records.get(active ?? '')?.button;
    row?.setAttribute('aria-pressed','false');
    active = undefined;
    details?.abort();
    inspector.hidden = true;
    inspectorBody.replaceChildren();
    if (restoreFocus) row?.focus({preventScroll:true});
  }
  close.addEventListener('click',() => closeInspector(true));
  inspector.addEventListener('keydown',event => {
    if (event.key === 'Escape' && !event.defaultPrevented) closeInspector(true);
  });
  /** @param {number} width */
  function resizeInspector(width) {
    inspector.style.width = Math.min(720,Math.max(320,width))+'px';
  }
  let resizeStart = 0;
  resize.addEventListener('pointerdown',event => {
    if (event.button !== 0) return;
    resizeStart = inspector.offsetWidth+event.clientX;
    resize.setPointerCapture(event.pointerId);
  });
  resize.addEventListener('pointermove',event => {
    if (resize.hasPointerCapture(event.pointerId)) resizeInspector(resizeStart-event.clientX);
  });
  resize.addEventListener('dblclick',() => { inspector.style.width = ''; });
  resize.addEventListener('keydown',event => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    resizeInspector(inspector.offsetWidth+(event.key === 'ArrowLeft' ? 16 : -16));
  });
  function followTail() {
    if (follow && !root.hidden) scroll.scrollTop = scroll.scrollHeight;
  }
  scroll.addEventListener('scroll', () => {
    if (!root.hidden && root.getClientRects().length) {
      follow = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 24;
    }
  }, { passive: true });

  /** @param {string} id */
  function matching(id) {
    const span = spans.get(id);
    return !selection || !span || span.start <= selection[1] && span.end >= selection[0];
  }

  /** @param {HTMLElement} mark @param {string} id */
  function onTimelineMark(mark, id) {
    mark.dataset.traceTarget = id;
    if (query) mark.dataset.searchMatch = String(matches.has(id));
    mark.addEventListener('click', () => {
      if (preventClick) return;
      const row = rows.find(item => item.id === id || item.events.some(event => event.id === id));
      if (row) { turns.delete(row.run_id); calls.delete(row.id); }
      const event = standalone.find(record => record.id === id);
      if (event) turns.delete(event.role === 'summary' ? '' : event.run_id ?? '');
      draw();
      const detail = nodes.get(id)?.button ?? records.get(id)?.button;
      if (detail) {
        follow = false;
        windowed.reveal(detail);
        selectRecord(id);
        detail.focus({ preventScroll:true });
      }
    });
  }

  function refreshTimeline() {
    bars.style.width = zoom * 100 + '%';
    const events = [...standalone, ...rows.flatMap(row => row.events)];
    const entries = [...events, ...rows.toReversed()].filter(item => item.started_ms !== null)
      .sort((left,right) => (left.started_ms ?? 0) - (right.started_ms ?? 0));
    spans = new Map(entries.map((item,index) => {
      const start = timed ? item.started_ms ?? 0 : index;
      return [item.id,{start,end:start+(timed ? item.elapsed_ms ?? 0 : 1)}];
    }));
    start = spans.get(entries[0]?.id ?? '')?.start ?? 0;
    end = [...spans.values()].reduce((end,span) => Math.max(end,span.end),start+1);
    const percent = /** @param {number} timestamp */ (timestamp) => 100 * (timestamp - start) / (end - start);
    const activeRange = drag?.range ?? selection;
    bars.replaceChildren();
    if (activeRange) {
      const region = element('span', 'howhow-trace-selection');
      region.style.left = percent(activeRange[0]) + '%';
      region.style.width = (percent(activeRange[1]) - percent(activeRange[0])) + '%';
      bars.append(region);
    }
    for (const row of rows) {
      const span = spans.get(row.id);
      if (!span) continue;
      const mark = element('button', 'howhow-trace-bar');
      mark.type = 'button';
      const total = row.elapsed_ms;
      const first = row.timing?.first_token_ms;
      const decode = row.timing?.decode_ms;
      mark.style.left = `min(${percent(span.start)}%, calc(100% - 3px))`;
      if (total == null) mark.classList.add('howhow-trace-start');
      else {
        mark.style.width = Math.max(.2,percent(span.end)-percent(span.start))+'%';
        if (first != null && total) mark.style.setProperty('--trace-first', Math.min(100, 100 * first / total) + '%');
      }
      const label = [new Date(row.started_ms).toLocaleTimeString(),
        total == null ? '' : '总耗时 ' + total + ' ms', first == null ? '' : '首 token ' + first + ' ms',
        decode == null ? '' : '解码 ' + decode + ' ms'].filter(Boolean).join(' · ');
      mark.ariaLabel = '查看 ' + label + ' 的请求';
      tip(mark, label, '', 'top');
      onTimelineMark(mark, row.id);
      bars.append(mark);
    }
    for (const event of events) {
      const span = spans.get(event.id);
      if (!span || event.started_ms == null) continue;
      const point = element('button', 'howhow-trace-event');
      point.type = 'button';
      point.dataset.lane = event.kind === 'tool' ? 'tools' : event.role === 'user' ? 'input' : 'model';
      point.style.left = `min(${percent(span.start)}%, calc(100% - 4px))`;
      if (!timed || event.elapsed_ms != null) {
        point.style.width = `${percent(span.end)-percent(span.start)}%`;
      }
      const label = [eventLabel(event), new Date(event.started_ms).toLocaleTimeString(),
        event.elapsed_ms == null ? '' : `${event.elapsed_ms} ms`].filter(Boolean).join(' · ');
      point.ariaLabel = label;
      tip(point,label,'','top');
      onTimelineMark(point, event.id);
      bars.append(point);
    }
  }
  duration.addEventListener('click',() => {
    timed = !timed;
    duration.ariaPressed = String(timed);
    uiStorage.setItem(durationKey,String(timed));
    selection = undefined;
    refreshTimeline();
    draw();
  });
  const timeAt = /** @param {number} x */ (x) => {
    const rect = bars.getBoundingClientRect();
    return start + Math.min(1, Math.max(0, (x - rect.left) / rect.width)) * (end - start);
  };
  viewport.addEventListener('keydown',event => {
    if (event.key !== 'Escape' || !selection) return;
    event.preventDefault();
    selection = undefined;
    refreshTimeline();
    draw();
  });
  viewport.addEventListener('wheel', event => {
    if (!event.deltaY) return;
    const x = event.clientX - viewport.getBoundingClientRect().left;
    const fraction = (viewport.scrollLeft + x) / bars.scrollWidth;
    event.preventDefault();
    zoom = Math.min(12,Math.max(1,zoom+(event.deltaY > 0 ? -1 : 1)));
    refreshTimeline();
    viewport.scrollLeft = fraction * bars.scrollWidth - x;
  }, { passive: false });
  viewport.addEventListener('contextmenu', event => event.preventDefault());
  bars.addEventListener('pointerdown', event => {
    if (event.button !== 0 && event.button !== 2) return;
    preventClick = false;
    drag = { x: event.clientX, start: timeAt(event.clientX), pan: event.button === 2, left: viewport.scrollLeft };
  });
  window.addEventListener('pointermove', event => {
    if (!drag || Math.abs(event.clientX - drag.x) < 4) return;
    if (drag.pan) {
      drag.moved = true;
      viewport.scrollLeft = drag.left - (event.clientX - drag.x);
      return;
    }
    const time = timeAt(event.clientX);
    drag.range = [Math.min(time, drag.start), Math.max(time, drag.start)];
    refreshTimeline();
  });
  window.addEventListener('pointerup', () => {
    if (!drag) return;
    const { range, pan, moved } = drag;
    drag = undefined;
    if (pan && !moved) { selection = undefined; refreshTimeline(); draw(); }
    if (range) { preventClick = true; selection = range; refreshTimeline(); draw(); }
  });
  window.addEventListener('pointercancel', () => { if (drag) { drag = undefined; refreshTimeline(); } });

  /** @param {TrajectoryEvent} record */
  function eventLabel(record) {
    if (record.kind === 'tool') return `工具 · ${record.preview}`;
    if (record.role === 'user') return '用户消息';
    if (record.role === 'summary') return '上下文摘要';
    return record.kind === 'reasoning' ? '思考' : '助手消息';
  }

  /** @param {TrajectoryEvent} record */
  function eventRecord(record) {
    let node = records.get(record.id);
    if (!node) {
      const button = recordButton('howhow-trace-record',record.id);
      button.dataset.traceRecord = record.kind;
      node = {button,record};
      records.set(record.id,node);
    }
    const previous = node.record;
    node.record = record;
    if (active === record.id && (previous.state !== record.state || previous.elapsed_ms !== record.elapsed_ms)) {
      void inspectEvent(record);
    }
    const images = record.attachments.filter(file => file.mime.startsWith('image/')).length;
    const files = record.attachments.length-images;
    const metadata = [record.kind === 'tool' ? record.preview : '', record.state,
      images ? `${images} 张图片` : '', files ? `${files} 个附件` : ''];
    if (record.elapsed_ms != null) metadata.push(`${record.elapsed_ms} ms`);
    if (record.kind !== 'tool' && record.preview) metadata.push(record.preview.split('\n')[0] ?? '');
    setText(node.button.firstChild,record.kind === 'tool' ? '工具' : eventLabel(record));
    setText(node.button.lastChild,metadata.filter(Boolean).join(' · '));
    return node.button;
  }

  /** @param {string} css @param {string} id */
  function recordButton(css,id) {
    const button = element('button',css+' howhow-trace-row');
    button.type = 'button';
    button.ariaPressed = String(active === id);
    button.append(element('span','howhow-trace-row-kind'),element('span','howhow-trace-row-content'));
    button.addEventListener('click',() => {
      if (active === id) closeInspector();
      else selectRecord(id);
    });
    return button;
  }

  /** @param {string} id */
  function selectRecord(id) {
    if (active === id) return;
    closeInspector();
    const request = nodes.get(id);
    const event = records.get(id);
    if (!request && !event) return;
    active = id;
    (request?.button ?? event?.button)?.setAttribute('aria-pressed','true');
    delete inspectorBody.dataset.traceTab;
    inspector.hidden = false;
    if (request) void inspect(request.row);
    else if (event) void inspectEvent(event.record);
  }

  /** @param {TrajectoryEvent} record */
  async function inspectEvent(record) {
    const sessionId = session?.id;
    if (!sessionId) return;
    const host = inspectorBody;
    inspectorTitle.textContent = eventLabel(record);
    details?.abort();
    const own = new AbortController();
    details = own;
    host.replaceChildren(element('p','detail-metadata','正在读取记录…'));
    try {
      const block = await request(wire.block, '/api/sessions/'+sessionId+'/trajectory-record/'+record.id,{ signal:own.signal });
      if (own.signal.aborted) return;
      const attachments = () => traceAttachments(sessionId,record.message_id,record.attachments);
      if ('text' in block) {
        traceTabs(host,[
          { label:'概述',content:() => {
            const preview = tracePreview(block.text,block.kind === 'reasoning');
            preview.append(attachments());
            return preview;
          }},
          { label:'原始内容',content:() => {
            const raw = traceText(block.text);
            for (const file of record.attachments) {
              const detail = element('details');
              detail.append(element('summary','',file.name),traceJson(file));
              raw.append(detail);
            }
            return raw;
          }},
        ],host.dataset.traceTab);
      } else {
        traceTabs(host,[
          { label:'概述',content:() => tracePreview(block.name+' · '+(record.state ?? '')) },
          { label:'参数',content:() => traceText(block.arguments) },
          { label:'结果',content:() => traceJson(block.result ?? null) },
          { label:'计时',content:() => traceJson({ 开始:record.started_ms,耗时:record.elapsed_ms }) },
        ],host.dataset.traceTab);
      }
    } catch (error) {
      if (!own.signal.aborted) host.replaceChildren(element('p','dialog-error',errorMessage(error)));
    }
  }

  /** @param {TrajectoryRow} row */
  async function inspect(row) {
    if (!session) return;
    const snapshot = session;
    const host = inspectorBody;
    inspectorTitle.textContent = row.kind === 'summary' ? '整理上下文' : '模型请求';
    details?.abort();
    const own = new AbortController();
    details = own;
    host.replaceChildren(element('p', 'detail-metadata', '正在读取请求详情…'));
    try {
      const value = await request(wire.trajectoryDetail, '/api/sessions/' + snapshot.id + '/trajectory/' + row.id, { signal: own.signal });
      if (own.signal.aborted) return;
      const output = value.output ?? [];
      const tools = output.filter(block => block.kind === 'tool');
      const timing = value.result?.timing;
      traceTabs(host, [
        { label:'概述', content:() => {
          const preview = element('div','howhow-trace-overview');
          for (const block of output) {
            if ('text' in block) preview.append(tracePreview(block.text, block.kind === 'reasoning'));
            else if (snapshot.messages.some(message => message.blocks.some(item => item.id === block.id))) {
              const tool = element('button','quiet','查看工具详情 · ' + block.name);
              tool.addEventListener('click', () => openTool(block.id));
              preview.append(tool);
            }
          }
          if (!output.length) preview.append(element('p','detail-metadata', value.result?.error ?? '等待模型输出'));
          preview.append(traceAttachments(snapshot.id, row.id, value.attachments ?? []));
          return preview;
        }},
        { label:'输入', content:() => traceText(JSON.stringify(value.input, null, 2) ?? '') },
        ...(output.length || row.status !== 'running' ? [{
          label:'输出', content:() => traceJson(value.output ?? value.result?.output ?? value.result?.error ?? null),
        }] : []),
        ...(tools.length ? [{ label:'工具结果', content:() => {
          const body = element('div','howhow-trace-overview');
          for (const block of tools) {
            body.append(element('h4','',block.name),traceJson(block.result ?? value.commands?.find(command => command.call_id === block.call_id) ?? null));
          }
          return body;
        }}] : []),
        { label:'计时', content:() => traceJson({ 开始: new Date(row.started_ms).toLocaleString(), 总耗时:row.elapsed_ms,
          首Token:timing?.first_token_ms, 解码:timing?.decode_ms, 重试:timing?.retries }) },
        { label:'用量', content:() => traceJson(value.result?.usage ?? { 估算输入:row.input_tokens }) },
      ], host.dataset.traceTab);
    } catch (error) {
      if (!own.signal.aborted) host.replaceChildren(element('p', 'dialog-error', errorMessage(error)));
    }
  }

  /** @type {Map<string,{button:HTMLButtonElement,row:TrajectoryRow}>} */
  const nodes = new Map([]);
  function draw() {
    if (!session) return;
    const snapshot = session;
    /** @param {TrajectoryEvent} record */
    function matchesEvent(record) {
      return matching(record.id) && (!query || matches.has(record.id) ||
        [eventLabel(record), record.preview, ...record.attachments.map(file => file.name)]
          .some(value => value.toLowerCase().includes(query)));
    }
    const visible = rows.toReversed().flatMap(row => {
      const label = [row.step ? '步骤 ' + row.step : '模型请求',
        row.kind === 'summary' ? '整理上下文' : '编码请求',
        { running: '进行中', completed: '已完成', cancelled: '已停止', interrupted: '已中断', failed: '失败' }[row.status],
        new Date(row.started_ms).toLocaleTimeString(), (row.usage?.prompt_tokens ?? row.input_tokens).toLocaleString() + ' 输入 token',
        row.usage?.completion_tokens != null ? row.usage.completion_tokens.toLocaleString() + ' 输出 token' : '',
        row.elapsed_ms != null ? (row.elapsed_ms / 1000).toFixed(2) + ' 秒' : '',
      ].filter(Boolean).join(' · ');
      const showRequest = matching(row.id)
        && (!query || matches.has(row.id) || label.toLowerCase().includes(query));
      const events = row.events.filter(matchesEvent);
      if (!showRequest && !events.length) return [];
      let node = nodes.get(row.id);
      if (!node) {
        const button = recordButton('howhow-request-row',row.id);
        button.dataset.requestId = row.id;
        node = {button,row};
        nodes.set(row.id, node);
      }
      const settled = node.row.status !== row.status || node.row.events.length !== row.events.length
        || node.row.events.some((event,index) => event.state !== row.events[index]?.state);
      node.row = row;
      setText(node.button.firstChild,row.kind === 'summary' ? '压缩' : '请求');
      setText(node.button.lastChild,label);
      if (settled && active === row.id) void inspect(row);
      const prompts = events.filter(event => event.role === 'user');
      const output = events.filter(event => event.role !== 'user');
      return [{ id: row.id, run:row.run_id, started: row.started_ms, step:row.step, showRequest, prompts, output }];
    });
    const wanted = new Set(visible.map(row => row.id));
    for (const [id, node] of nodes) {
      if (!wanted.has(id)) {
        if (active === id) closeInspector();
        node.button.remove();
        nodes.delete(id);
      }
    }
    const groups = visible.map(row => {
      const request = row.showRequest ? nodes.get(row.id)?.button : undefined;
      /** @type {HTMLElement[]} */ const items = [];
      if (row.step) {
        let step = steps.get(row.id);
        if (!step) {
          step = element('div','howhow-trace-step','步骤 '+row.step);
          steps.set(row.id,step);
        }
        items.push(step);
      }
      items.push(...row.prompts.map(eventRecord));
      if (request) items.push(request);
      const tools = row.output.filter(record => record.kind === 'tool');
      for (const record of row.output) {
        if (record === tools[0]) items.push(groupButton('call:'+row.id,tools.length+' 次工具调用',calls,row.id,'howhow-trace-call'));
        if (record.kind !== 'tool' || !calls.has(row.id) || query) items.push(eventRecord(record));
      }
      return { key:row.run, started:row.started, items };
    });
    for (const record of standalone.filter(matchesEvent)) {
      groups.push({ key:record.role === 'summary' ? '' : record.run_id ?? '',
        started:record.started_ms ?? -1, items:[eventRecord(record)] });
    }
    groups.sort((left,right) => left.started - right.started);
    /** @type {string | undefined} */ let previous;
    /** @type {HTMLElement[]} */ const items = [];
    for (const group of groups) {
      if (previous !== group.key) {
        const turn = snapshot.runs.findIndex(run => run.id === group.key) + 1;
        items.push(groupButton('turn:'+group.key+':'+group.started, turn ? '第 '+turn+' 轮' : '轮次之间',
          turns, group.key, 'howhow-trace-turn'));
        previous = group.key;
      }
      if (!turns.has(group.key) || query) items.push(...group.items);
    }
    if (!items.length) items.push(element('p','howhow-request-empty detail-metadata','没有匹配的轨迹记录。'));
    const turnKeys = [...new Set(groups.map(group => group.key))];
    const callKeys = rows.filter(row => row.events.some(record => record.kind === 'tool')).map(row => row.id);
    updateFoldControl(allTurns,'轮次',!!turnKeys.length && turnKeys.every(key => turns.has(key)));
    updateFoldControl(allCalls,'调用',!!callKeys.length && callKeys.every(key => calls.has(key)));
    windowed.update(items);
    if (query && active) {
      const selected = nodes.get(active)?.button ?? records.get(active)?.button;
      if (selected && !items.includes(selected)) closeInspector();
    }
  }
  /** @param {HTMLButtonElement} button @param {string} name @param {boolean} folded */
  function updateFoldControl(button,name,folded) {
    button.textContent = (folded ? '⊞ ' : '⊟ ')+name;
    button.ariaLabel = (folded ? '展开' : '收起')+name;
    button.ariaPressed = String(folded);
  }

  /** @param {string} id @param {string} label @param {Set<string>} folded @param {string} key @param {string} css */
  function groupButton(id,label,folded,key,css) {
    let button = groupButtons.get(id);
    if (!button) {
      button = element('button',css);
      button.type = 'button';
      button.addEventListener('click', () => {
        if (folded.has(key)) folded.delete(key);
        else folded.add(key);
        draw();
      });
      groupButtons.set(id,button);
    }
    button.textContent = label;
    button.ariaExpanded = String(!folded.has(key) || !!query);
    return button;
  }
  allTurns.addEventListener('click', () => {
    if (allTurns.ariaPressed === 'true') turns.clear();
    else for (const id of [...rows.map(row => row.run_id), ...standalone.map(row => row.role === 'summary' ? '' : row.run_id ?? '')]) turns.add(id);
    draw();
  });
  allCalls.addEventListener('click', () => {
    if (allCalls.ariaPressed === 'true') calls.clear();
    else for (const row of rows) if (row.events.some(record => record.kind === 'tool')) calls.add(row.id);
    draw();
  });

  /** @param {string | null} [before] */
  async function load(before = null) {
    if (root.hidden || !session || loadingEarlier) return;
    controller?.abort();
    const own = new AbortController();
    controller = own;
    loadingEarlier = before !== null;
    earlier.disabled = loadingEarlier;
    earlier.textContent = loadingEarlier ? '正在加载更早的历史…' : '加载更早的历史';
    loadError.hidden = true;
    try {
      const base = `/api/sessions/${session.id}/trajectory`;
      const result = await request(wire.trajectory, before === null ? base : `${base}?before=${encodeURIComponent(before)}`,
        { signal: own.signal });
      if (own.signal.aborted) return;
      const batch = result.requests.map(row => ({ ...row, events: row.events ?? [] }));
      const existing = new Map(rows.map(row => [row.id, row]));
      for (const row of batch) existing.set(row.id, row);
      rows = [...existing.values()].sort((left, right) => right.started_ms - left.started_ms);
      const grouped = new Set(rows.flatMap(row => row.events.map(record => record.id)));
      const pending = new Map(standalone.map(record => [record.id, record]));
      for (const record of result.standalone ?? []) pending.set(record.id, record);
      standalone = [...pending.values()].filter(record => !grouped.has(record.id));
      if (before !== null || !loadedEarlier) earlierCursor = result.earlier;
      if (before !== null) loadedEarlier = true;
      const anchor = loadingEarlier ? windowed.anchor() : undefined;
      if (anchor) follow = false;
      earlier.hidden = !earlierCursor;
      refreshTimeline();
      draw();
      if (anchor) windowed.restore(anchor.item,anchor.top);
      else followTail();
    } catch (error) {
      if (!own.signal.aborted) {
        loadError.textContent = errorMessage(error);
        loadError.hidden = false;
      }
    } finally {
      if (controller === own) {
        loadingEarlier = false;
        earlier.disabled = false;
        earlier.textContent = '加载更早的历史';
      }
    }
  }
  filter.addEventListener('input', () => {
    searchRequest?.abort();
    clearTimeout(searchTimer);
    query = filter.value.trim().toLowerCase();
    matches.clear();
    draw();
    refreshTimeline();
    if (!query || !session) return;
    const id = session.id;
    const text = query;
    searchTimer = window.setTimeout(async () => {
      const pending = new AbortController();
      searchRequest = pending;
      try {
        const result = await request(wire.trajectoryMatches, '/api/sessions/' + id + '/trajectory/search?q='
          + encodeURIComponent(text), { signal:pending.signal });
        if (pending.signal.aborted) return;
        matches = new Set([...result.requests, ...result.records]);
        draw();
        refreshTimeline();
      } catch (error) {
        if (!pending.signal.aborted) { setText(loadError, errorMessage(error)); loadError.hidden = false; }
      }
    }, 160);
  });
  earlier.addEventListener('click', () => { if (earlierCursor) void load(earlierCursor); });
  refresh.addEventListener('click', () => void load());
  return {
    root,
    /** @param {boolean} visible */
    show(visible) {
      root.hidden = !visible;
      clearInterval(timer);
      if (visible) {
        follow = true;
        const selected = nodes.get(active ?? '');
        const event = records.get(active ?? '');
        if (details?.signal.aborted) {
          if (selected) void inspect(selected.row);
          else if (event) void inspectEvent(event.record);
        }
        void load();
        timer = setInterval(() => { if (session?.runs.at(-1)?.state.kind !== 'finished') void load(); }, 1200);
      } else { controller?.abort(); details?.abort(); loadingEarlier = false; }
    },
    /** @param {Session | null} snapshot */
    update(snapshot) {
      const reset = session?.id !== snapshot?.id;
      const finished = session?.runs.at(-1)?.state.kind !== 'finished' && snapshot?.runs.at(-1)?.state.kind === 'finished';
      session = snapshot;
      if (reset) {
        controller?.abort(); details?.abort(); searchRequest?.abort(); clearTimeout(searchTimer);
        closeInspector();
        nodes.clear(); records.clear(); groupButtons.clear(); steps.clear(); turns.clear(); calls.clear(); windowed.update([]);
        query = ""; matches.clear();
        rows = []; standalone = []; active = undefined; filter.value = '';
        earlierCursor = undefined; loadingEarlier = false; loadedEarlier = false;
        earlier.hidden = true; loadError.hidden = true;
        selection = undefined; drag = undefined; follow = true;
      zoom = 1;
      }
      if (reset || finished) void load();
    },
  };
}
