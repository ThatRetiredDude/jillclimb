let r = Proxy.revocable({}, {});
Reflect.get(r.proxy, {
  toString() {
    r.revoke();
    return "x";
  },
});
