const item = { length: 2, 0: "x" };
item[Symbol.isConcatSpreadable] = true;
const deep = [3];
const nested = [2, deep];
nested[Symbol.isConcatSpreadable] = false;
nested.length = 3;
const a = new Array(4);
a[1] = nested;
a[3] = item;
const zero = a.flat(-1);
const one = a.flat(undefined);
const frac = a.flat(1.9);
const all = a.flat(Infinity);
zero.length === 2 && zero[0] === nested && zero[1] === item
  && one.length === 3 && one[0] === 2 && one[1] === deep && one[2] === item
  && frac.length === 3 && frac[1] === deep && all.length === 3 && all[1] === 3;
