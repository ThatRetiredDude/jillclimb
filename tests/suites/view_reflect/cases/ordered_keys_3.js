var b = new ArrayBuffer(4, { maxByteLength: 4 }), a = new Int16Array(b, 0, 2);
b.resize(2);
var x = Reflect.ownKeys(a);
b.resize(4);
var y = Reflect.ownKeys(a);
x.length === 0 && y.length === 2 && y[1] === "1";
