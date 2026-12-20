const traps = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
const pair = Proxy.revocable({}, traps);
pair.revoke();
inspect.call(
  Object.create(null),
  new Proxy([], traps),
  pair.proxy,
  new Uint8Array(1),
  new String("x"),
  () => 0,
);
