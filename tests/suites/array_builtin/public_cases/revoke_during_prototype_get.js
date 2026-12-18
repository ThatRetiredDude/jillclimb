function test(proto) {
  let pair = Proxy.revocable(function() {}, {
    get(t, k) {
      if (k !== "prototype") throw 1;
      pair.revoke();
      return proto;
    },
  });
  return Reflect.construct(Array, [], pair.proxy);
}
let base = {}, a = test(base), threw = false;
try {
  test(0);
} catch (e) {
  threw = e instanceof TypeError;
}
threw && Array.isArray(a) && Object.getPrototypeOf(a) === base;
