var a = new Int32Array(new SharedArrayBuffer(4)), order = "";
Atomics.waitAsync(a, 0, 0, 3).value.then(v => {
  order += v === "timed-out" ? "C" : "?";
});
var epoch = Atomics.waitAsync(a, 0, 0, 2).value;
Atomics.waitAsync(a, 0, 0, 1).value.then(v => {
  order += v === "timed-out" ? "A" : "?";
});
