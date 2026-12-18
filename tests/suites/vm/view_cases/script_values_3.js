var b = new ArrayBuffer(8);
var d = new DataView(b);
d.setInt8(4, -17);
var n = b.transfer(7);
new Int8Array(n).at(4) === -17;
