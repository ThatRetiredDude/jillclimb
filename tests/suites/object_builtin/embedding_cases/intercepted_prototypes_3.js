let pair = Proxy.revocable([], {
  get(t, key) {
    if (key !== Symbol.toStringTag) throw 0;
    pair.revoke();
  },
});
let tag = Object.prototype.toString.call(pair.proxy), err;
try {
  Object.prototype.toString.call(pair.proxy);
} catch (e) {
  err = e;
}
tag === "[object Array]" && err instanceof TypeError;
