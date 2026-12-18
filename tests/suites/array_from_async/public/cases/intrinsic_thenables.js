var ok = false, trace = 0, context = {};
function mark(n) {
  trace = trace * 10 + n;
}
Promise.resolve = function() {
  throw 9;
};
var items = {
  length: 1,
  0: {
    then(r) {
      mark(2);
      r(4);
    },
  },
};
function C(n) {
  if (n === 1) mark(1);
  return {
    then(r) {
      if (this.length === 1 && this[0] === 11) mark(5);
      r(9);
    },
  };
}
function map(v, k) {
  if (this === context && v === 4 && k === 0) mark(3);
  return {
    then(r) {
      mark(4);
      r(11);
    },
  };
}
var p = Array.fromAsync.call(C, items, map, context);
p.then(v => {
  ok = v === 9 && trace === 12345;
});
trace === 1;
