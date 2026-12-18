var t = new Uint8Array(1),
  v = {
    valueOf() {
      throw 7;
    },
  };
var r = Proxy.revocable({}, {});
r.revoke();
Reflect.set(t, "-0", v, r.proxy) && Reflect.set(t, 1, v, r.proxy)
  && (function() {
    try {
      Reflect.set(t, 0, v, r.proxy);
      return false;
    } catch (e) {
      return e instanceof TypeError;
    }
  })();
