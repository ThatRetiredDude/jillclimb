var n = 0, a = Uint8Array.fromHex("ab");
var p = new Proxy(
  {},
  {
    get: function(t, k, r) {
      if (k === "alphabet") return "other";
      throw 1;
    },
  },
);
try {
  a.setFromBase64("AA==", p);
} catch (e) {
  if (e instanceof TypeError) n++;
}
var h = Proxy.revocable(
  {},
  {
    get: function() {
      h.revoke();
      return "base64";
    },
  },
);
try {
  a.setFromBase64("AA==", h.proxy);
} catch (e) {
  if (e instanceof TypeError) n++;
}
var target = {};
Object.defineProperty(target, "alphabet", { value: "base64" });
var bad = new Proxy(target, {
  get: function() {
    return "base64url";
  },
});
try {
  a.setFromBase64("AA==", bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 3 && a.toHex() === "ab";
