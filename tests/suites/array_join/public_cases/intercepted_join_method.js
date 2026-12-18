const r = Proxy.revocable([], {
  get(t, k) {
    if (k === "join") {
      r.revoke();
      return 0;
    }
    throw 1;
  },
});
let refused = false;
try {
  Array.prototype.toString.call(r.proxy);
} catch (e) {
  refused = e instanceof TypeError;
}
delete Object.prototype.toString;
const p = new Proxy([], {
  get(t, k, receiver) {
    if (receiver !== p) throw 2;
    return k === Symbol.toStringTag ? "Guest" : null;
  },
});
refused && Array.prototype.toString.call(p) === "[object Guest]";
