import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { navigationAction, session, sessionAction } from '../../ui/contracts.js';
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

const patchSamples = array(unrestricted);
for (const mode of ['indexed', 'legacy']) {
  /** @type {unknown[]} */
  const changes = checked(patchSamples, samples[mode], `Rust ${mode} patches`);
  assert.equal(changes.length, 2);
  const updated = mergeSessionPatch(history, changes[0]);
  assert.deepEqual(updated, updatedHistory, `Rust ${mode} patch should replace and append records`);
  assert.equal(updated.messages[0], history.messages[0], 'Untouched message should be reused');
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
