const make = (function*() {}).constructor;
const f = make("x", "try { yield 1 } finally { yield x }");
const a = f(2), b = f(3), value = {}, reason = {};
const next = a.next, finish = b.return, fail = a.throw;
const first = next.call(a), second = next.call(b);
const x = finish.call(a, value), y = fail.call(b, reason);
let caught;
try {
  next.call(b);
} catch (e) {
  caught = e;
}
const last = next.call(a);
!first.done && first.value === 1 && !second.done && second.value === 1
  && !x.done && x.value === 2 && !y.done && y.value === 3
  && last.done && last.value === value && caught === reason
  && next.call(b).done;
