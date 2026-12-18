var ok = false,
  trace = 0,
  target = {},
  items = {
    get length() {
      trace = 1;
      return 2;
    },
    get 0() {
      trace = 10 * trace + 3;
      return 20;
    },
  };
function C(n) {
  trace = 10 * trace + 2;
  if (n !== 2 || arguments.length !== 1) throw 1;
  return target;
}
Array.fromAsync.call(C, items, function(v, i) {
  trace = 10 * trace + 4 + i;
  items[1] = 22;
  return v;
}).then(a => {
  ok = a === target && a.length === 2 && a[0] === 20 && a[1] === 22;
});
trace;
