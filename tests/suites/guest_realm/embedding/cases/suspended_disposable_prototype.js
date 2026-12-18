function construct(name, primitive) {
  let other, calls = 0, stack, thrown;
  const pair = Proxy.revocable(function() {}, {
    get(target, key, receiver) {
      if (key !== "prototype" || receiver !== pair.proxy) throw 1;
      calls++;
      pair.revoke();
      other = create(true);
      return primitive ? null : other[name].prototype;
    },
  });
  try {
    stack = Reflect.construct(globalThis[name], [], pair.proxy);
  } catch (e) {
    thrown = e;
  }
  if (calls !== 1 || !other) return false;
  if (primitive) return thrown instanceof TypeError && stack === undefined;
  return Object.getPrototypeOf(stack) === other[name].prototype
    && stack.disposed === false;
}
