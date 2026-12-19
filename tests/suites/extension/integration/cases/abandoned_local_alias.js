let a = new SharedArrayBuffer(1);
let b = new SharedArrayBuffer(2);
let c = new SharedArrayBuffer(3);
new Uint8Array(c)[0] = 42;
if (alias(a) !== undefined || alias(a, b) !== undefined) throw 1;
new Uint8Array(a)[0] = 7;
new Uint8Array(b)[0];
