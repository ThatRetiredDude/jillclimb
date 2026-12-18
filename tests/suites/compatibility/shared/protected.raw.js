// Only the embedder can install this detach key.
const locked = new ArrayBuffer(4);
const view = new Uint8Array(locked);
view[0] = 42;
protect(locked);
function transferLocked() { return locked.transfer(); }

// A finite wait beyond the clock's range must still be cancellable.
const waiting = new Int32Array(new SharedArrayBuffer(4));
const pending = Atomics.waitAsync(waiting, 0, 0, Number.MAX_VALUE);
let woken = "";
pending.value.then(v => { woken += v; });
pending.async
