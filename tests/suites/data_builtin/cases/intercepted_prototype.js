var b = new ArrayBuffer(6, { maxByteLength: 8 }), log = "";
var n = {
  valueOf: function() {
    log += "n";
    return 4;
  },
};
var t = new Proxy(DataView.bind(null), {
  get: function(o, k, r) {
    if (k === "prototype" && r === t) log += "p";
    b.resize(2);
    return DataView.prototype;
  },
});
try {
  Reflect.construct(DataView, [b, 1, n], t);
} catch (e) {
  if (e instanceof RangeError) log += "r";
}
log === "npr";
