import { session } from '../../ui/contracts.js';

/** @param {import('../../types/contracts.js').SessionAction} action */
const matchAction = action => action;

matchAction({ action: 'read', run_id: 'run', read: true, manual: false });
// @ts-expect-error Rust requires the manual flag on a read action.
matchAction({ action: 'read', run_id: 'run', read: true });
// @ts-expect-error Rust expects a boolean.
matchAction({ action: 'pin', pinned: 'true' });

/** @param {unknown} value */
function confirmSnapshot(value) {
  if (!session(value)) return;
  value.messages[0]?.blocks.forEach(block => {
    if (block.kind === 'tool') void block.call_id;
  });
}

/** @type {'call_id' extends keyof import('../../types/contracts.js').Block ? true : false} */
const needsToolNarrowing = false;

export { confirmSnapshot, needsToolNarrowing };
