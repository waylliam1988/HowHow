import assert from 'node:assert/strict';
import test from 'node:test';
import { textForSubmission } from '../../ui/reference-text.js';

test('preserves a malformed quoted reference typed directly into a draft', () => {
  const input = String.raw`Read @quote("\q") before answering.`;
  assert.equal(textForSubmission(input), input);
});

test('expands a valid quote to Markdown', () => {
  assert.equal(textForSubmission(String.raw`@quote("one\ntwo")`), '> one\n> two');
});
