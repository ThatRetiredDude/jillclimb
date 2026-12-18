let calls = 0;
const prototype = {};
const message = {
  toString() {
    ++calls;
    return "ready";
  },
};
function make(proto) {
  const pair = Proxy.revocable(function() {}, {
    get(target, name) {
      if (name !== "prototype") throw 1;
      pair.revoke();
      return proto;
    },
  });
  return Reflect.construct(TypeError, [message], pair.proxy);
}
const e = make(prototype);
let invalid = false;
try {
  make(null);
} catch (err) {
  invalid = err instanceof TypeError;
}
invalid && calls === 1 && Object.getPrototypeOf(e) === prototype
  && e.message === "ready";
