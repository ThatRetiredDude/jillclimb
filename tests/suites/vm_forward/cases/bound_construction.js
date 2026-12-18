function C(a, b, c) {
  this.nt = new.target;
  this.x = a * 100 + b * 10 + c;
}
function D() {}
const receiver = {};
const inner = C.bind(receiver, 1);
const outer = inner.bind(receiver, 2);
const a = new outer(3);
const b = Reflect.construct(outer, [3], inner);
const c = Reflect.construct(outer, [3], D);
if (a.nt !== C || b.nt !== C || c.nt !== D) throw 1;
if (Reflect.getPrototypeOf(c) !== D.prototype || receiver.x !== undefined)
  throw 2;
if (!outer[Symbol.hasInstance](a) || outer[Symbol.hasInstance](c)) throw 3;
a.x + b.x + c.x;
