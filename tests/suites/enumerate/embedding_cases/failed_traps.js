let count = 0, pair = Proxy.revocable({}, {});
pair.revoke();
let bad = new Proxy(
  {},
  {
    ownKeys() {
      return ["a", "a"];
    },
  },
);
for (let proxy of [pair.proxy, bad]) {
  try {
    for (let key in proxy) throw 1;
  } catch (e) {
    if (e instanceof TypeError) count++;
  }
}
count === 2;
