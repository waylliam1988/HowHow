import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileRead, navigationAction, outputPage, permission, session, sessionAction } from '../../ui/contracts.js';
import { mergeSessionPatch } from '../../ui/session-stream.js';
import { array, checked, isRecord, unrestricted } from '../../ui/validation.js';

/** @typedef {import('../../types/contracts.js').SessionAction} SessionAction */
/** @typedef {import('../../types/contracts.js').NavigationAction} NavigationAction */

/** @satisfies {{ [K in SessionAction['action']]: SessionAction & { action: K } }} */
const sessionRequests = {
  archive: { action: 'archive' },
  restore: { action: 'restore' },
  rename: { action: 'rename', title: 'New title' },
  pin: { action: 'pin', pinned: true },
  read: { action: 'read', run_id: 'run-1', read: true, manual: false },
};

/** @satisfies {{ [K in NavigationAction['action']]: NavigationAction & { action: K } }} */
const navigationRequests = {
  rename_project: { action: 'rename_project', project: 'project', title: 'New name' },
  remove_project: { action: 'remove_project', project: 'project' },
  reorder_projects: { action: 'reorder_projects', order: ['project', 'another-project'] },
  add_project: { action: 'add_project', project: 'project' },
  view: { action: 'view', group_by: 'workspace_tree', order_by: 'manual', archived_filter: 'show' },
  collapse: { action: 'collapse', project: 'project', collapsed: true },
  reorder: { action: 'reorder', key: 'project', order: ['session-2', 'session-1'] },
};

/** @type {unknown} */
const samples = JSON.parse(readFileSync(0, 'utf8'));
assert(isRecord(samples), 'Rust wire samples must be an object');

const snapshot = checked(session, samples.snapshot, 'Rust session_view');
const history = checked(session, samples.history, 'Rust history_view');
const updatedHistory = checked(session, samples.updatedHistory, 'Updated Rust history_view');
assert.equal(history.history_offset, 1);
assert.deepEqual(history.messages, snapshot.messages.slice(1));
const earlierMessage = snapshot.messages[0];
assert(earlierMessage, 'Full snapshot should include the earlier message');
assert.equal(history.turn_outline?.[earlierMessage.run_id]?.prompt, 'Earlier prompt');
checked(array(permission), samples.permissions, 'Rust permission presets');

const completed = snapshot.runs.find(run => run.state.kind === 'finished' && run.state.outcome === 'completed');
assert.equal(completed?.files[0]?.path, 'notes.md');
const afterFile = completed?.files[0]?.after;
assert(isRecord(afterFile), 'File change should carry the saved after-version');
assert.equal(afterFile.version, 'new-version');
assert.equal(completed?.undo?.outcome, 'complete');
const response = snapshot.messages.find(message => message.role === 'assistant');
assert.equal(response?.usage?.prompt_tokens_details?.cached_tokens, 40);
assert.equal(response?.usage?.completion_tokens_details?.reasoning_tokens, 12);
const edit = response?.blocks.find(block => block.kind === 'tool' && block.state === 'ok');
assert(edit?.kind === 'tool', 'Snapshot should have a completed edit');
assert.equal(edit.metadata?.change?.path, 'notes.md');
assert.match(edit.metadata?.change?.diff ?? '', /\+New/);

assert(isRecord(samples.pages), 'Expected Rust pagination samples');
const lines = checked(fileRead, samples.pages.lines, 'Rust read_file line page');
assert.deepEqual([lines.content, lines.unit, lines.next?.offset, lines.complete], ['甲乙\n', 'lines', 2, false]);
assert(!Object.hasOwn(lines, 'instructions'), 'Tool receipt should exclude directory instructions');
const bytes = checked(fileRead, samples.pages.bytes, 'Rust file byte page');
assert.deepEqual([bytes.content, bytes.unit, bytes.next?.offset, bytes.complete], ['甲', 'utf8_bytes', 3, false]);
const output = checked(outputPage, samples.pages.output, 'Rust history output with continuation');
assert.equal(output.content, '甲o');
assert.equal(output.complete, false);
assert.deepEqual(output.next, { output_id: 'output-1', offset: 4, limit: 4 });
const finalOutput = checked(outputPage, samples.pages.finalOutput, 'Rust final history output page');
assert.deepEqual([finalOutput.content, finalOutput.complete, finalOutput.next], ['k', true, null]);

const patchSamples = array(unrestricted);
assert.equal(history.projection.last_attempt.kind, 'running');
for (const mode of ['indexed', 'legacy']) {
  /** @type {unknown[]} */
  const changes = checked(patchSamples, samples[mode], `Rust ${mode} patches`);
  assert.equal(changes.length, 2);
  const updated = mergeSessionPatch(history, changes[0]);
  assert.deepEqual(updated, updatedHistory, `Rust ${mode} patch should replace and append records`);
  assert.equal(updated.messages[0], history.messages[0], 'Untouched message should be reused');
  const attempt = updated.projection.last_attempt;
  assert.equal(attempt.kind, 'committed');
  assert(attempt.kind === 'committed' && attempt.summary_id, 'Committed projection needs its summary ID');
  const summary = updated.messages.find(message => message.role === 'summary');
  assert.equal(attempt.summary_id, summary?.id);
  assert.equal(attempt.run_id, summary?.run_id);
  assert.equal(history.runs.find(run => run.id === attempt.run_id)?.budget?.input_tokens, 13_120);
  assert.equal(updated.runs.find(run => run.id === attempt.run_id)?.budget?.input_tokens, 7_800);
  assert.deepEqual(mergeSessionPatch(updated, changes[1]), history, `Rust ${mode} patch should truncate records`);
}

/**
 * @template T
 * @param {import('../../ui/validation.js').Guard<T>} guard
 * @param {Record<string, T>} requests
 */
function serializeRequests(guard, requests) {
  return Object.fromEntries(Object.entries(requests).map(([action, body]) => [
    action, JSON.stringify(checked(guard, body, `JS request ${action}`)),
  ]));
}

process.stdout.write(JSON.stringify({
  session: serializeRequests(sessionAction, sessionRequests),
  navigation: serializeRequests(navigationAction, navigationRequests),
}));
