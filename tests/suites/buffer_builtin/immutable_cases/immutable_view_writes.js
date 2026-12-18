var m = new ArrayBuffer(8);
new Uint8Array(m)[0] = 11;
var b = m.transferToImmutable();
var a = new Uint8Array(b),
  d = new DataView(b),
  n = 0,
  bad = {
    valueOf: function() {
      throw 1;
    },
  };
try {
  d.setInt32(bad, bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  d.setBigInt64(bad, bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.setFromBase64("AQ==", {
    get alphabet() {
      throw 2;
    },
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.setFromHex("");
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 4 && a.toHex() === "0b00000000000000" && a.toBase64() === "CwAAAAAAAAA="
  && d.getUint8(0) === 11;
