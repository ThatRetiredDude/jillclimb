let a = new ArrayBuffer(4);
let b = a;
$262.detachArrayBuffer(a);
if (b.byteLength !== 0) throw 1;
