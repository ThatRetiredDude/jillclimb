// A fixed view can be out of bounds at the checkpoint and valid again later.
const store = new ArrayBuffer(16, {maxByteLength: 32});
const fixed = new DataView(store, 4, 12);
const tracking = new Uint8Array(store, 4);
fixed.setFloat16(0, -0, true);
fixed.setBigInt64(4, -7n, false);
store.resize(8);

// Transfer keeps the old views detached and the new bytes immutable.
const source = Uint8Array.fromHex("00feff01");
const frozen = source.buffer.transferToImmutable(6);
const readOnly = new Uint8Array(frozen);

// Waiters are keyed by byte address, not view width or length.
const shared = new SharedArrayBuffer(16, {maxByteLength: 32});
const wide = new BigInt64Array(shared, 8);
const narrow = new Int32Array(shared, 0, 4);
let trace = "";
const first = Atomics.waitAsync(wide, 0, 0n);
const second = Atomics.waitAsync(narrow, 2, 0);
first.value.then(v => { if (v === "ok") trace += "A"; });
second.value.then(v => { if (v === "ok") trace += "B"; });
first.async && second.async && tracking.length === 4 && source.buffer.detached;
