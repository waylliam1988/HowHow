import assert from 'node:assert/strict';
import test from 'node:test';
import { filePreview, fileRead, trajectory } from '../../ui/contracts.js';

test('accepts byte and line file pages from Rust, including saved byte read results', () => {
  const page = {
    path: 'notes.md', content: '# Notes', version: 'v1', file_bytes: 12, complete: false,
    range: { start_line: 1, end_line: 1, start_byte: 0, end_byte: 7 },
    next: { path: 'notes.md', offset: 7, limit: 7 }, unit: 'utf8_bytes',
  };
  assert.equal(filePreview(page), true);
  assert.equal(filePreview({ ...page, unit: 'lines', next: { ...page.next, offset: 2 } }), true);
  assert.equal(fileRead(page), true);
  assert.equal(filePreview({ ...page, unit: 'words' }), false);
});

test('accepts the numeric trajectory offset and string cursor used by Rust', () => {
  const page = { requests: [], standalone: [], next: 50, earlier: 'request-id' };
  assert.equal(trajectory(page), true);
  assert.equal(trajectory({ ...page, next: null, earlier: null }), true);
  assert.equal(trajectory({ ...page, next: '50' }), false);
});
