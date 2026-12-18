const b = new SharedArrayBuffer(8, { maxByteLength: 16 });
const a = new Int32Array(b), fixed = new Int32Array(b, 0, 2);
b;
