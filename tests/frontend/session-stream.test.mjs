import assert from 'node:assert/strict';
import test from 'node:test';
import { session, sessionAction } from '../../ui/contracts.js';
import { mergeSessionPatch } from '../../ui/session-stream.js';
import { checked } from '../../ui/validation.js';

const sessionNavigation = { pinned: false, renamed: false, visibility: 'active', reading: null };
const initial = checked(session, {
  id: 'session', title: 'Draft', project: 'project', created_ms: 0, model_selection: null,
  navigation: sessionNavigation, messages: [], commands: [], runs: [], permissions: [],
  projection: { summary_message_id: null, last_attempt: { kind: 'none' } },
  summary: { id: 'session', title: 'Draft', project: 'project', updated_ms: 0, blank: true,
    status: { kind: 'idle' }, navigation: sessionNavigation },
  draft: { text: '', restored_ids: [] }, model_name: null, retry_run: null,
  experience: { origin: null, profile_id: null, permission: null, parent_task: null,
    queue: [], attachments: [], message_attachments: {}, plan: [], questions: [] },
}, 'test snapshot');

const message = { id: 'message', run_id: 'run', role: 'user', blocks: [], step: 0,
  delivery: null, finish_reason: null, created_ms: null, usage: null };
const command = { id: 'command', run_id: 'run', call_id: 'call', output_id: 'output', timeout_seconds: 60,
  binding: { project: 'project', session_id: 'session', command: 'Get-Location', cwd: '.',
    shell: { executable: 'pwsh.exe', version: '7' }, mode: 'noninteractive' },
  state: { kind: 'awaiting_approval' }, decision: null, permission_source: null,
  output: { received_bytes: 0, saved_bytes: 0, tail: '', stderr_tail: '', truncated: false, encoding_loss: false } };

test('applies message changes and indexed command updates without altering the previous snapshot', () => {
  const changed = mergeSessionPatch(initial, { session: { id: initial.id, title: 'Updated' },
    message_count: 1, messages: [{ index: 0, message }], command_count: 1, commands: [{ index: 0, command }] });
  assert.equal(changed.title, 'Updated');
  assert.deepEqual(changed.messages, [message]);
  assert.deepEqual(changed.commands, [command]);
  assert.deepEqual(initial.messages, []);
  assert.deepEqual(initial.commands, []);
  const truncated = mergeSessionPatch(changed, { session: { id: initial.id }, message_count: 0,
    messages: [], command_count: 0, commands: [] });
  assert.deepEqual(truncated.messages, []);
  assert.deepEqual(truncated.commands, []);
});

test('accepts legacy command arrays and validates patches against the current connection snapshot', () => {
  const update = { session: { id: initial.id, commands: [command] }, message_count: 0, messages: [] };
  assert.deepEqual(mergeSessionPatch(initial, update).commands, [command]);
  assert.throws(() => mergeSessionPatch(undefined, update), /初始快照/);
  assert.throws(() => mergeSessionPatch(initial, { ...update, session: { id: 'another-session' } }), /初始快照/);
  assert.throws(() => mergeSessionPatch(initial, { ...update, message_count: 2, messages: [{ index: 1, message }] }), /更新不完整/);
  assert.throws(() => mergeSessionPatch(initial, { ...update, command_count: 1, commands: [{ index: -1, command }] }), /格式无效/);
  assert.throws(() => mergeSessionPatch(initial, { ...update, command_count: 1, commands: [{ index: 1, command }] }), /更新超出范围/);
});

test('validates the required fields on tagged session actions', () => {
  assert.equal(sessionAction({ action: 'read', run_id: 'run', read: true, manual: false }), true);
  assert.equal(sessionAction({ action: 'read', run_id: 'run', read: true }), false);
  assert.equal(sessionAction({ action: 'pin', pinned: 'true' }), false);
});
