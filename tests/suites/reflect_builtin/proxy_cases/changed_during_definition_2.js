let p = Proxy.revocable(
    {},
    {
      defineProperty() {
        throw 1;
      },
    },
  ),
  ran = 0,
  err;
let d = {
  get value() {
    ran++;
    p.revoke();
    return 2;
  },
};
try {
  Reflect.defineProperty(p.proxy, 813421, d);
} catch (e) {
  err = e;
}
ran === 1 && err instanceof TypeError;
