let g = create();
function* local() {
  yield 17;
  return 19;
}
const remote = g.eval("(function* () { yield 17; return 19 })");
function verify(make, methods, inner, outer) {
  const x = make(), y = make();
  const a = methods.next.call(x);
  const b = methods.next.call(x);
  const c = x.next();
  y.next();
  const d = methods.return.call(y, 73);
  const proto = Object.getPrototypeOf;
  return !a.done && a.value === 17 && proto(a) === inner
    && b.done && b.value === 19 && proto(b) === outer
    && c.done && c.value === undefined && proto(c) === inner
    && d.done && d.value === 73 && proto(d) === outer;
}
verify(remote, local(), g.Object.prototype, Object.prototype)
  && verify(local, remote(), Object.prototype, g.Object.prototype);
