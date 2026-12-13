'use strict';

// Message identity is independent of authentication. No prompts are stored in browser storage.
globalThis.DueAgentiCompose = (() => {
  function nonce() {
    const bytes = new Uint8Array(16);
    globalThis.crypto.getRandomValues(bytes);
    return Array.from(bytes, (n) => n.toString(16).padStart(2, '0')).join('');
  }
  function payload(job, text, routing) {
    const result = { job, testo: text.trim() };
    if (routing) {
      result.mode = routing.mode || 'question';
      result.thread_id = routing.thread_id || '';
      const recipients = Array.from(new Set(routing.recipients || [])).sort();
      result.recipients = recipients.includes('all') ? ['all'] : recipients;
      result.reply_to = routing.reply_to || null;
    }
    return result;
  }
  function same(a, b) { return JSON.stringify(a) === JSON.stringify(b); }
  class Pending {
    constructor(makeNonce = nonce) { this.makeNonce = makeNonce; this.message = null; }
    prepare(input) {
      if (!this.message || !same(this.message.input, input)) {
        // Editing text, target or mode is an explicit new message, not a replay of the old one.
        this.message = { input: structuredCopy(input), nonce: this.makeNonce() };
      }
      return { ...structuredCopy(this.message.input), nonce: this.message.nonce };
    }
    acknowledge(id) { if (this.message?.nonce === id) this.message = null; }
  }
  function structuredCopy(input) { return JSON.parse(JSON.stringify(input)); }
  function confirmed(receipt, message) { return receipt.fatto === true && (!receipt.nonce || receipt.nonce === message.nonce); }
  return { payload, same, confirmed, Pending };
})();
if (typeof module !== 'undefined') module.exports = globalThis.DueAgentiCompose;
