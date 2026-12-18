var b = new SharedArrayBuffer(16),
  a = new Int32Array(b),
  z = new BigInt64Array(b, 8),
  log = "";
function track(w, k) {
  if (w.async !== true) throw 1;
  w.value.then(function(v) {
    log += k + (v === "timed-out" ? "t" : v === "ok" ? "n" : "?");
  });
}
track(Atomics.waitAsync(a, 2, 0, 5.01), "A");
track(Atomics.waitAsync(z, 0, 0n, Number.MIN_VALUE), "B");
track(Atomics.waitAsync(a, 2, 0, 0.5), "C");
track(Atomics.waitAsync(a, 2, 0), "D");
Atomics.waitAsync(a, 2, 1, 9).value === "not-equal"
  && Atomics.waitAsync(a, 2, 0, 0).value === "timed-out";
