import { patch } from './contracts.js';
import { checked } from './validation.js';

/** @typedef {import('../types/contracts.js').Session} Session */

/** @template T @param {T[]} previous @param {number} count
 * @param {Iterable<[number, T], undefined, unknown>} changes @param {string} label */
function updateRecords(previous, count, changes, label) {
  const next = previous.slice(0, count);
  for (const [index, record] of changes) {
    if (index >= count) throw new Error(`${label}更新超出范围，正在重新连接。`);
    next[index] = record;
  }
  if (next.length !== count || Array.from(next).some(record => record === undefined)) throw new Error(`${label}更新不完整，正在重新连接。`);
  return next;
}

/** @param {Session | undefined} snapshot @param {unknown} value @returns {Session} */
export function mergeSessionPatch(snapshot, value) {
  const change = checked(patch, value, '对话更新');
  if (!snapshot || change.session.id !== snapshot.id) throw new Error('更新缺少初始快照，正在重新连接。');
  const messages = updateRecords(snapshot.messages, change.message_count,
    change.messages.map(item => [item.index, item.message]), '消息');
  const commands = change.session.commands ?? snapshot.commands;
  return {
    ...snapshot, ...change.session, messages,
    commands: change.command_count === undefined ? commands : updateRecords(
      commands, change.command_count, change.commands.map(item => [item.index, item.command]), '命令'),
  };
}
