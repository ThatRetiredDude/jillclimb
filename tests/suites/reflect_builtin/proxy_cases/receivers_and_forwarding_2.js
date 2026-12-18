let r = Proxy.revocable(
  {},
  {
    get get() {
      r.revoke();
      return function(t, k, recv) {
        return recv === r.proxy;
      };
    },
  },
);
Reflect.get(r.proxy, "x");
