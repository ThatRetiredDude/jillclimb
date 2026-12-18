var b = new ArrayBuffer(1), log = "";
var r = Proxy.revocable(DataView.bind(null), {
  get: function() {
    r.revoke();
    return null;
  },
});
try {
  Reflect.construct(DataView, [b], r.proxy);
} catch (e) {
  if (e instanceof TypeError) log += "r";
}
var h = Proxy.revocable(DataView.bind(null), {
  get: function() {
    h.revoke();
    return DataView.prototype;
  },
});
log === "r" && Reflect.construct(DataView, [b], h.proxy).buffer === b;
