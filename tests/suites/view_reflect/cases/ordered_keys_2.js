var b = new ArrayBuffer(1, { maxByteLength: 4 }), a = new Uint8Array(b);
a.x = 5;
var k = Reflect.ownKeys(a);
b.resize(3);
var m = Reflect.ownKeys(a);
b.transfer();
var n = Reflect.ownKeys(a);
k.length === 2 && k[1] === "x" && m.length === 4 && m[2] === "2"
  && n.length === 1 && n[0] === "x";
