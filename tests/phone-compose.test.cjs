'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const compose = require(path.join(process.cwd(), 'src/phone/compose.js'));

test('a lost acknowledgement reuses its nonce while edits create an explicit new message', () => {
  let n = 0;
  const pending = new compose.Pending(() => 'nonce-' + ++n);
  const first = compose.payload('job-1', 'Domanda Ω', { thread_id: 't1', recipients: ['builder'] });
  assert.equal(pending.prepare(first).nonce, pending.prepare(first).nonce);
  assert.equal(n, 1);
  const edited = compose.payload('job-1', 'Domanda Ω', { thread_id: 't2', recipients: ['builder'] });
  assert.equal(pending.prepare(edited).nonce, 'nonce-2');
  pending.acknowledge('nonce-1');
  assert.equal(pending.prepare(edited).nonce, 'nonce-2');
  pending.acknowledge('nonce-2');
  assert.equal(pending.prepare(edited).nonce, 'nonce-3');
});
test('canonical recipients do not create a duplicate and the queued copy cannot be mutated', () => {
  let n = 0; const pending = new compose.Pending(() => '' + ++n);
  const first = compose.payload('job-1', 'Dati 😀', { recipients: ['critic', 'builder', 'critic'] });
  const second = compose.payload('job-1', 'Dati 😀', { recipients: ['builder', 'critic'] });
  assert.deepEqual(first, second);
  const submitted = pending.prepare(first); first.recipients.push('researcher');
  assert.deepEqual(submitted.recipients, ['builder', 'critic']);
  submitted.recipients.push('researcher');
  assert.equal(pending.prepare(second).nonce, '1');
});
test('an acknowledgement for a previous job cannot clear a new job or a changed mode', () => {
  const old = compose.payload('job-1', '17 campioni', { mode: 'question' });
  assert.equal(compose.same(old, compose.payload('job-2', '17 campioni', { mode: 'question' })), false);
  assert.equal(compose.same(old, compose.payload('job-1', '17 campioni', { mode: 'directive' })), false);
  assert.equal(compose.same(old, compose.payload('job-1', '17 campioni', { mode: 'question' })), true);
});
test('legacy payloads keep the original fields and a generated nonce has bounded entropy', () => {
  assert.deepEqual(compose.payload('legacy', ' Testo Ω '), { job: 'legacy', testo: 'Testo Ω' });
  const pending = new compose.Pending(); const ids = new Set();
  for (let n = 0; n < 1000; n++) { const item = pending.prepare(compose.payload('legacy', '' + n)); assert.match(item.nonce, /^[0-9a-f]{32}$/); ids.add(item.nonce); }
  assert.equal(ids.size, 1000);
});

test('all recipients dominates named mentions without exceeding the nine-voice admission limit', () => {
  const body = compose.payload('room', 'Domanda', { recipients: ['all', 'orchestrator', 'inventor', 'researcher', 'architect', 'builder', 'critic', 'verifier', 'librarian', 'optimizer'] });
  assert.deepEqual(body.recipients, ['all']);
});
test('only the matching receipt, or a successful legacy acknowledgement, confirms delivery', () => {
  const message = { nonce: 'one' };
  assert.equal(compose.confirmed({ fatto: true, nonce: 'one' }, message), true);
  assert.equal(compose.confirmed({ fatto: true }, message), true);
  assert.equal(compose.confirmed({ fatto: true, nonce: 'other' }, message), false);
  assert.equal(compose.confirmed({ fatto: false, nonce: 'one' }, message), false);
});
