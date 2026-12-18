var b = new SharedArrayBuffer(4), a = new Int32Array(b), effects = "";
function wait(k) {
  var w = Atomics.waitAsync(a, 0, 0);
  if (!w.async) throw 1;
  w.value.then(function(v) {
    if (v === "ok") effects += k;
  });
}
wait("A");
wait("B");
var empty = Atomics.notify(a, 0, { valueOf: () => undefined });
var count = {
  valueOf: function() {
    if (Atomics.notify(a, 0, 1) !== 1) throw 2;
    wait("C");
    return 1.5;
  },
};
var n = Atomics.notify(a, 0, count);
var no = Atomics.notify(a, 0, -Infinity),
  last = Atomics.notify(a, 0, undefined);
empty === 0 && no === 0 && n === 1 && last === 1 && effects === ""
  && Atomics.notify(a, 0) === 0;
