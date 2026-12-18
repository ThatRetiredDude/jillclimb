var b = new ArrayBuffer(8, { maxByteLength: 10 }),
  a = new Int16Array(b, 4, 2),
  o = {};
a.constructor = o;
b.resize(2);
o[Symbol.species] = function(buffer, offset, n) {
  if (buffer !== b || offset !== 4 || n !== 0) throw 1;
  return new Uint8Array(1);
};
a.subarray(-1).length === 1;
