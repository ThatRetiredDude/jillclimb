let a = globalThis, b = child(), methods = (async function*() {})();
let make = b.eval("(async function*(){yield 17})");
let warm = make(), queued = make(), end = make(), cold = make();
let trace = 0, checks = true;
function gate(world) {
  let pair = world.Promise.withResolvers();
  Object.defineProperty(pair.promise, "then", {
    get() {
      checks = false;
      throw 0;
    },
  });
  return pair;
}
function observe(p, caller, world, value, done, digit) {
  if (Object.getPrototypeOf(p) !== caller.Promise.prototype) checks = false;
  p.then(x => {
    trace = trace * 10 + digit;
    if (
      Object.getPrototypeOf(x) !== world.Object.prototype
      || x.value !== value || x.done !== done
    ) checks = false;
  }, () => {
    checks = false;
  });
}
let av = gate(a), bv = gate(b);
observe(methods.next.call(warm), a, b, 17, false, 1);
observe(methods.next.call(queued), a, b, 17, false, 2);
observe(methods.return.call(queued, bv.promise), a, b, 29, true, 5);
observe(methods.return.call(queued, bv.promise), a, b, 29, true, 9);
observe(methods.next.call(end), a, b, 17, false, 3);
observe(methods.return.call(cold, av.promise), a, a, 31, true, 7);
observe(cold.next(), b, a, undefined, true, 8);
