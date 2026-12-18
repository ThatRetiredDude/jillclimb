function C(a, b) {
  this.nt = new.target;
  this.n = a + b;
}
function D() {}
const handler = {
  construct(f, args, nt) {
    if (this !== handler || f !== C || !Array.isArray(args)) throw 1;
    if (nt === p) return args;
    if (nt === D) return Reflect.construct(f, args, nt);
    return 7;
  },
};
const p = new Proxy(C, handler);
if ((new p(1, 2))[1] !== 2) throw 2;
const instance = Reflect.construct(p, [2, 3], D);
if (instance.nt !== D || instance.n !== 5) throw 3;
try {
  Reflect.construct(p, [], C);
  throw 4;
} catch (e) {
  if (!(e instanceof TypeError)) throw 5;
}
handler.construct = null;
const forwarded = Reflect.construct(p, [4, 5], D);
forwarded.nt === D && forwarded.n === 9
  && Reflect.getPrototypeOf(forwarded) === D.prototype;
