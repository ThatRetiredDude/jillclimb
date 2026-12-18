const p = Iterator.prototype;
const a = [1, 2, 3];
let sum = 0, empty = false;
const outcome = a.values().forEach(function(v, k) {
  "use strict";
  if (this !== undefined || arguments.length !== 2 || k + 1 !== v) throw 1;
  sum += v;
});
function reduce(prev, v, k) {
  "use strict";
  if (this !== undefined || arguments.length !== 3 || k + 1 !== v) throw 2;
  return prev === undefined ? 10 * v : prev + v;
}
try {
  [].values().reduce(reduce);
} catch (e) {
  empty = e instanceof TypeError;
}
sum === 6 && outcome === undefined && empty
  && a.values().reduce(reduce) === 6
  && a.values().reduce(reduce, undefined) === 15
  && a.values().some(v => v === 3) && a.values().every(v => v > 0)
  && a.values().find(v => v > 1) === 2 && [].values().find(v => v) === undefined
  && [].values().every(v => false) && ![].values().some(v => true);
