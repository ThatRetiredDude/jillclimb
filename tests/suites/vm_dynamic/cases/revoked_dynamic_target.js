for (const value of [null, {}]) {
  const proxy = Proxy.revocable(function() {}, {
    get(_, name) {
      if (name !== "prototype") throw 1;
      proxy.revoke();
      return value;
    },
  });
  const make = () => Reflect.construct(Function, ["return 42"], proxy.proxy);
  if (value === null) {
    try {
      make();
      throw 2;
    } catch (e) {
      if (!(e instanceof TypeError)) throw e;
    }
  } else {
    const fn = make();
    if (Object.getPrototypeOf(fn) !== value || fn() !== 42) throw 3;
  }
  try {
    make();
    throw 4;
  } catch (e) {
    if (!(e instanceof TypeError)) throw e;
  }
}
const pair = Proxy.revocable(function() {}, {});
const bound = pair.proxy.bind(null);
pair.revoke();
try {
  Reflect.construct(Function, [], bound);
  throw 5;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
Function("return 7")() === 7;
