var a = new Int32Array(new SharedArrayBuffer(8)),
  b = new BigInt64Array(a.buffer);
a.buffer;
