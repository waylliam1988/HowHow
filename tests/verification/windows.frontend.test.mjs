import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import fc from 'fast-check';
import { JSDOM } from 'jsdom';
import { mergeSessionPatch } from '../../ui/session-stream.js';
import { closeTab, emptyLayout, floatTab, loadLayout, moveTab, replaceTab, splitPane } from '../../ui/dock.js';
import { parseAnsiLines } from '../../ui/ansi.js';

const params = numRuns => ({ seed: 1213167432, numRuns });
const message = (id, step) => ({
  id: String(id), run_id: 'run', role: 'user', blocks: [], step,
  delivery: null, finish_reason: null, created_ms: null, usage: null,
});
const makeCommand = (id, bytes) => ({
  id: String(id), run_id: 'run', call_id: 'call', output_id: 'output', timeout_seconds: 60,
  binding: { project: 'project', session_id: 'session', command: 'Get-Location', cwd: '.',
    shell: { executable: 'pwsh.exe', version: '7' }, mode: 'noninteractive' },
  state: { kind: 'awaiting_approval' }, decision: null, permission_source: null,
  output: { received_bytes: bytes, saved_bytes: bytes, tail: '', stderr_tail: '', truncated: false, encoding_loss: false },
});
const operation = fc.record({
  kind: fc.constantFrom('append', 'replace', 'remove', 'truncate'), at: fc.nat(15), value: fc.nat(100),
});
function alter(items, op, create) {
  const next = [...items];
  const at = op.at % Math.max(1, next.length);
  if (op.kind === 'append') next.push(create(next.length, op.value));
  else if (op.kind === 'replace' && next.length) next[at] = create(at, op.value);
  else if (op.kind === 'remove') next.splice(at, 1);
  else if (op.kind === 'truncate') next.length = at;
  return next;
}
function diff(before, after, field) {
  return after.flatMap((item, index) => Object.is(before[index], item) ? [] : [{ index, [field]: item }]);
}

test('SSE indexed and legacy patches round-trip to the full snapshot', () => {
  fc.assert(fc.property(fc.array(fc.tuple(operation, operation, fc.boolean()), { minLength: 1, maxLength: 32 }), steps => {
    let snapshot = { id: 'session', title: 'draft', messages: [], commands: [] };
    for (const [msg, cmd, legacy] of steps) {
      const expected = { ...snapshot, title: String(msg.value), messages: alter(snapshot.messages, msg, message),
        commands: alter(snapshot.commands, cmd, makeCommand) };
      const patch = { session: { id: snapshot.id, title: expected.title }, message_count: expected.messages.length,
        messages: diff(snapshot.messages, expected.messages, 'message') };
      if (legacy) patch.session.commands = expected.commands;
      else {
        patch.command_count = expected.commands.length;
        patch.commands = diff(snapshot.commands, expected.commands, 'command');
      }
      const frozen = structuredClone(snapshot);
      const merged = mergeSessionPatch(snapshot, patch);
      assert.deepEqual(merged, expected);
      assert.deepEqual(snapshot, frozen);
      snapshot = merged;
    }
  }), params(1024));
});

test('dock ownership, selection and geometry survive random tab actions and reload', () => {
  Object.assign(globalThis, { innerWidth: 1024, innerHeight: 768 });
  const action = fc.tuple(fc.constantFrom('open', 'close', 'split', 'move', 'float', 'replace'), fc.nat(20), fc.nat(20));
  fc.assert(fc.property(fc.array(action, { minLength: 1, maxLength: 40 }), actions => {
    let dock = emptyLayout();
    let serial = 0;
    for (const [action, a, b] of actions) {
      const tab = dock.tabs[a % dock.tabs.length];
      const pane = dock.panes[b % dock.panes.length];
      const create = () => ({ id: 'file:' + ++serial, kind: 'file', reference: String(serial), scrollTop: 0 });
      if (action === 'open') {
        const added = create();
        dock.tabs.push(added);
        moveTab(dock, added.id, pane.id);
      } else if (tab) {
        if (action === 'close') closeTab(dock, tab.id);
        if (action === 'move') moveTab(dock, tab.id, pane.id, a);
        if (action === 'split') splitPane(dock, pane.id, a % 2 ? 'left' : 'right', tab.id);
        if (action === 'replace') replaceTab(dock, tab.id, create());
        if (action === 'float') floatTab(dock, tab.id, { x: 100*a-500, y: 100*b-600, width: 125*b, height: 80*a });
      }
      const owned = dock.panes.flatMap(pane => pane.tabs).concat(dock.floats.map(item => item.tab));
      assert.deepEqual(owned.toSorted(), dock.tabs.map(tab => tab.id).toSorted());
      assert.equal(new Set(owned).size, owned.length);
      assert.ok(dock.panes.some(pane => pane.id === dock.activePane) || dock.floats.some(item => item.tab === dock.activePane));
      for (const pane of dock.panes) {
        assert.ok(pane.tabs.length ? pane.tabs.includes(pane.selected) : pane.selected === null);
      }
      for (const { rect } of dock.floats) {
        assert.ok(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= innerWidth && rect.y + rect.height <= innerHeight);
      }
      const loaded = loadLayout(JSON.parse(JSON.stringify(dock)));
      assert.deepEqual(loaded, dock);
      dock = loaded;
    }
  }), params(1024));
});

const word = fc.array(fc.constantFrom('a', '0', ' ', '中', '🙂', 'e\u0301'), { maxLength: 8 }).map(characters => characters.join(''));
const visible = input => parseAnsiLines(input).map(row => row.map(span => span.text).join(''));
test('ANSI styling preserves Unicode and rows, and carriage returns overwrite without deleting the suffix', () => {
  fc.assert(fc.property(fc.array(fc.array(fc.tuple(word, fc.constantFrom(0, 1, 3, 31, 32, 39)), {
    maxLength: 7,
  }), { minLength: 1, maxLength: 8 }), rows => {
    const output = rows.map(row => row.map(([text, color]) => '\x1b[' + color + 'm' + text).join('')).join('\n');
    assert.deepEqual(visible(output), rows.map(row => row.map(([text]) => text).join('')));
  }), params(1024));
  fc.assert(fc.property(fc.stringMatching(/^[a-z]{1,20}$/), fc.stringMatching(/^[0-9]{1,20}$/), (before, after) => {
    assert.deepEqual(visible('\x1b[31m' + before + '\x1b[0m\r' + after), [after + before.slice(after.length)]);
  }), params(1024));
  fc.assert(fc.property(fc.constantFrom('カ', '中', '🙂'), fc.constantFrom('\u3099', '\u0301', '\ufe0f'),
    fc.stringMatching(/^[a-z]{1,12}$/), (wide, mark, rest) => {
      assert.deepEqual(visible(wide + mark + rest + '\rX'), ['X ' + rest]);
    }), params(256));
});

test('Markdown full and incremental rendering preserve local Windows link ranges', async () => {
  const html = readFileSync(new URL('../../ui/index.html', import.meta.url), 'utf8');
  const { window } = new JSDOM(html, { url: 'http://127.0.0.1:47831/' });
  Object.assign(globalThis, { window, document: window.document, HTMLElement: window.HTMLElement, CustomEvent: window.CustomEvent, localStorage: window.localStorage });
  try {
    const { renderMarkdown } = await import('../../ui/markdown.js');
    const name = fc.array(fc.constantFrom('file', '中', ' ', '_', '-', '.'), { minLength: 1, maxLength: 6 }).map(parts => parts.join('') + '.rs');
    fc.assert(fc.property(name, fc.integer({ min: 1, max: 3000 }), fc.nat(30), fc.boolean(), fc.boolean(),
      (file, first, width, windows, absolute) => {
        const host = document.createElement('div');
        const last = first + width;
        const path = windows
          ? (absolute ? 'D:\\project\\src\\' : '.\\src\\') + file
          : './src/' + file;
        const target = path.replaceAll(' ', '%20') + '#L' + first + '-L' + last;
        const md = '## Log\n\n[open](<' + target + '>)\n\n**Done**';
        renderMarkdown(host, md.slice(0, Math.floor(md.length / 2)), false, true);
        renderMarkdown(host, md);
        const fresh = document.createElement('div');
        renderMarkdown(fresh, md);
        assert.equal(host.innerHTML, fresh.innerHTML);
        const link = host.querySelector('.markdown-fileLink');
        assert.ok(link, md);
        let opened;
        host.addEventListener('howhow-open-file', event => { opened = event.detail; });
        link.click();
        assert.equal(opened?.path, path);
        assert.equal(opened?.line, first);
        assert.equal(opened?.endLine, width ? last : undefined);
      }), params(512));
  } finally {
    window.close();
  }
});
