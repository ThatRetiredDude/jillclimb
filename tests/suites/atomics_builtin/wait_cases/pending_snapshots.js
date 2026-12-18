var b = new SharedArrayBuffer(16, { maxByteLength: 32 }),
  a = new Int32Array(b),
  z = new BigInt64Array(b, 8),
  log = "",
  one = Atomics.waitAsync(a, 2, 0, Infinity),
  two = Atomics.waitAsync(z, 0, 0n, NaN);
one.value.then(function(v) {
  if (v === "ok") log += "A";
});
two.value.then(function(v) {
  if (v === "ok") log += "B";
});
b.grow(32);
var zero = Atomics.notify(a, 3), first = Atomics.notify(z, 0, 1);
one.async === true && two.async === true && one.value instanceof Promise
  && two.value instanceof Promise && one.value !== two.value && zero === 0
  && first === 1 && log === "";
