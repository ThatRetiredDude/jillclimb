var b = new ArrayBuffer(1, { maxByteLength: 3 }), log = "";
try {
  b.resize(Infinity);
} catch (e) {
  if (e instanceof RangeError && b.byteLength === 1) log += "i";
}
var arg = {
  valueOf: function() {
    log += "v";
    b.transfer();
    return -1;
  },
};
try {
  new ArrayBuffer(1).resize(arg);
} catch (e) {
  if (e instanceof TypeError) log += "f";
}
try {
  b.resize(arg);
} catch (e) {
  if (e instanceof RangeError && b.detached) log += "r";
}
log === "ifvr";
