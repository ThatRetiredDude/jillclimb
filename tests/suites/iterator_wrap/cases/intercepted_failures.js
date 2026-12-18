let n = 0;
const reason = {},
  i = new Proxy(
    {},
    {
      get(t, k) {
        if (k === "next") return () => ({ value: 1 });
        if (k === "return") n++;
        throw 8;
      },
    },
  );
try {
  Iterator.prototype.some.call(i, () => {
    throw reason;
  });
} catch (e) {
  if (e === reason) n++;
}
const p = Proxy.revocable({}, {});
p.revoke();
try {
  Iterator.prototype.every.call(p.proxy, () => true);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 3;
