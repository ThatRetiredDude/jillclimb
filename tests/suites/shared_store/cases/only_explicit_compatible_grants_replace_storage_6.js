let b = new SharedArrayBuffer(7, { maxByteLength: 13 });
let bytes = new Uint8Array(b), fixed = new Uint8Array(b, 0, 7);
bytes[0] = 71;
b;
