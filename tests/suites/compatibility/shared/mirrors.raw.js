// Both blocks start with the same bytes. Only one needs to publish a write.
const clean = new Uint8Array(new SharedArrayBuffer(4));
const dirty = new Uint8Array(new SharedArrayBuffer(4));
alias(clean.buffer);
alias(dirty.buffer);
initialize(clean.buffer, dirty.buffer);
dirty[3] = 42;
const intact = () => clean[3] === 4 && dirty[3] === 42;
intact();
