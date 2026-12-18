var b = new ArrayBuffer(8), source = new Uint8Array(b);
source[1] = 7;
var t = b.transferToImmutable(),
  v = new DataView(t),
  a = new Uint8Array(t),
  log = "";
Promise.resolve().then(function() {
  try {
    v.setUint8(1, 3);
  } catch (e) {
    if (e instanceof TypeError) log += "d";
  }
  try {
    Atomics.store(a, 1, 5);
  } catch (e) {
    if (e instanceof TypeError) log += "s";
  }
});
