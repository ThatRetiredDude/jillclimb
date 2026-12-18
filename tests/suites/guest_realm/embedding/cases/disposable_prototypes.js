const other = create(), marker = {}, proto = {};
for (const name of ["DisposableStack", "AsyncDisposableStack"]) {
  const C = globalThis[name], foreign = other[name].prototype;
  const bound = other.Object.bind(null);
  const plain = Reflect.construct(C, [], bound);
  if (Object.getPrototypeOf(plain) !== foreign) throw 1;
  for (const result of [null, proto, marker, false]) {
    const p = Proxy.revocable(bound, {});
    const target = Function.prototype.bind.call(p.proxy, null);
    let calls = 0, thrown, stack;
    Object.defineProperty(target, "prototype", {
      get() {
        if (this !== target) throw 2;
        ++calls;
        if (result !== false) p.revoke();
        if (result === marker) throw marker;
        return result;
      },
    });
    try {
      stack = Reflect.construct(C, [], target);
    } catch (e) {
      thrown = e;
    }
    if (calls !== 1) throw 3;
    if (result === marker && thrown !== marker) throw 4;
    if (result === null && !(thrown instanceof TypeError)) throw 5;
    if (result === proto && Object.getPrototypeOf(stack) !== proto) throw 6;
    if (result === false) {
      if (Object.getPrototypeOf(stack) !== foreign) throw 7;
      const moved = C.prototype.move.call(stack);
      if (
        !stack.disposed || moved.disposed
        || Object.getPrototypeOf(moved) !== C.prototype
      ) throw 8;
    }
  }
}
true;
