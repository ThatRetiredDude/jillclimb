var b = new ArrayBuffer(1, { maxByteLength: 3 }),
  a = new Uint8Array(b),
  log = "";
var p = new Proxy(
  {},
  {
    get: function(t, k, r) {
      if (r !== opt) throw 1;
      log += k;
      if (k === "alphabet") return "base64url";
      b.resize(3);
      return "strict";
    },
  },
);
var opt = Object.create(p);
var result = a.setFromBase64("-_8=", opt);
log === "alphabetlastChunkHandling" && result.written === 2
  && a.toHex() === "fbff00";
