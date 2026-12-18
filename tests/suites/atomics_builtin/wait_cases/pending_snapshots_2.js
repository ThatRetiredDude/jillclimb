Promise.resolve().then(function() {
  log += "X";
});
var second = Atomics.notify(a, 2, Infinity);
second === 1 && Atomics.notify(z, 0) === 0 && b.byteLength === 32 && log === "";
