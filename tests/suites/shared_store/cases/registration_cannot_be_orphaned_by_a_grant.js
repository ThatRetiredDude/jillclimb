let b = new SharedArrayBuffer(8);
let a = new Int32Array(b);
Atomics.waitAsync(a, 0, 0);
b;
