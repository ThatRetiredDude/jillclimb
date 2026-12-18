Reflect.get = null;
function check(C, useObject) {
  let trace = "", value, error;
  let proto = {};
  let input = {
    valueOf() {
      trace += "n";
      return 9007199254740993n;
    },
  };
  let ctor = Proxy.revocable(function() {}, {
    get(t, k, r) {
      if (k !== "prototype" || r !== ctor.proxy) throw "wrong lookup";
      trace += "p";
      ctor.revoke();
      return useObject ? proto : null;
    },
  });
  try {
    value = Reflect.construct(C, [input], ctor.proxy);
  } catch (e) {
    error = e;
  }
  if (trace !== (C === Number ? "np" : "p")) return false;
  if (!useObject) return error instanceof TypeError;
  return Object.getPrototypeOf(value) === proto
    && C.prototype.valueOf.call(value)
      === (C === Number ? 9007199254740992 : true);
}
check(Number, true) && check(Number, false)
  && check(Boolean, true) && check(Boolean, false);
