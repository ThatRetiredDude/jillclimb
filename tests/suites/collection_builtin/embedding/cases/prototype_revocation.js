function check(C, args, proto) {
  let count = 0;
  let pair = Proxy.revocable(function() {}, {
    get(t, k) {
      if (k !== "prototype") throw "unexpected";
      count++;
      pair.revoke();
      return proto;
    },
  });
  try {
    let x = Reflect.construct(C, args, pair.proxy);
    return count === 1 && proto !== null && Object.getPrototypeOf(x) === proto;
  } catch (e) {
    return count === 1 && proto === null && e instanceof TypeError;
  }
}
function both(C, args) {
  return check(C, args, {}) && check(C, args, null);
}
both(Map, []) && both(Set, []) && both(WeakMap, []) && both(WeakSet, [])
  && both(WeakRef, [{}]) && both(FinalizationRegistry, [() => {}]);
