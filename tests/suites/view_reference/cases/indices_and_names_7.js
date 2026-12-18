var a = new Uint8Array(3);
a[1] = 5;
var d = new DataView(a.buffer);
d.getUint8(1) === 5 && a.length === 3;
