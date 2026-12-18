// Growth must zero discarded bytes, not restore the value from before shrinkage.
let outside = false, immutable = false;
try {
  fixed.getUint8(0);
} catch (e) {
  outside = e instanceof TypeError;
}
try {
  readOnly.fill(1);
} catch (e) {
  immutable = e instanceof TypeError;
}
store.resize(24);
tracking[3] = 42;
shared.grow(32);
const notified = Atomics.notify(narrow, 2, 1);
Promise.resolve().then(() => {
  trace += "/";
});
globalThis.check = () => trace === "A/B";
outside && fixed.buffer === tracking.buffer && tracking.length === 20
  && Object.is(fixed.getFloat16(0, true), -0) && fixed.getUint8(3) === 42
  && fixed.getBigInt64(4, false) === 0n && source.length === 0
  && source.buffer.detached
  && immutable && frozen.immutable && readOnly.toHex() === "00feff010000"
  && narrow.length === 4 && wide.length === 3 && notified === 1
  && Atomics.notify(wide, 0) === 1 && Atomics.notify(narrow, 2) === 0
  && trace === "";
