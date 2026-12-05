import assert from 'node:assert/strict';
import test from 'node:test';
import { parseAnsiLines } from '../../ui/ansi.js';

test('overprinting leaves the untouched terminal cells and their colors intact', () => {
  const red = 'var(--howhow-state-error-primary)';
  assert.deepEqual(parseAnsiLines('\x1b[31m1234\x1b[0m\rOK'), [[
    { text: 'OK', style: undefined },
    { text: '34', style: { color: red } },
  ]]);
});

test('overprinting a wide character clears its second column', () => {
  assert.deepEqual(parseAnsiLines('甲乙\rX'), [[{ text: 'X 乙', style: undefined }]]);
});

test('overprinting a decomposed wide character clears its combining mark', () => {
  assert.deepEqual(parseAnsiLines('カ\u3099x\rQ'), [[{ text: 'Q x', style: undefined }]]);
});

test('erasing a line preserves the cursor and carries the active color to the next line', () => {
  const green = { color: 'var(--howhow-state-success-primary)' };
  assert.deepEqual(parseAnsiLines('abc\r\x1b[32m\x1b[Kdone\nnext\x1b[0m'), [
    [{ text: 'done', style: green }],
    [{ text: 'next', style: green }],
  ]);
});

test('a trailing incomplete color sequence is hidden until its remaining bytes arrive', () => {
  const first = 'before \x1b[32;';
  assert.deepEqual(parseAnsiLines(first), [[{ text: 'before ', style: undefined }]]);
  assert.deepEqual(parseAnsiLines(first + '1mName\nNext\x1b[0m'), [
    [{ text: 'before ', style: undefined }, { text: 'Name', style: { color: 'var(--howhow-state-success-primary)', fontWeight: 700 } }],
    [{ text: 'Next', style: { color: 'var(--howhow-state-success-primary)', fontWeight: 700 } }],
  ]);
});
