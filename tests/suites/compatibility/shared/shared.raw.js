// Each fixed wrapper sees its own prefix of one growing local allocation.
const before = new Int32Array(new SharedArrayBuffer(4));
alias(before.buffer);
before[0] = 11;
const middle = new Int32Array(new SharedArrayBuffer(8));
alias(middle.buffer, before.buffer);
middle[1] = 22;
const after = new Int32Array(new SharedArrayBuffer(12));
alias(after.buffer, middle.buffer);
after[2] = 33;

// The waiting resolver and the queued Object conversion belong to the
// second realm even though the shared buffer was created in the first.
const other = child();
let boxed, woken = "";
Promise.resolve(17).then(other.Object).then(x => { boxed = x; });
const waiting = other.Atomics.waitAsync(before, 0, 11);
waiting.value.then(v => { woken += v; });

// Only this buffer is bound to a host block. Its bytes are not in the file.
const external = new SharedArrayBuffer(8, {maxByteLength: 16});
const live = new Uint8Array(external), fixed = new Uint8Array(external, 0, 8);
external;
