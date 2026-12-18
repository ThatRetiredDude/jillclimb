var b = new ArrayBuffer(10, { maxByteLength: 20 }),
  a = new Uint16Array(b, 2),
  o = {},
  log = "";
a.constructor = o;
o[Symbol.species] = function(buffer, offset, n) {
  if (buffer === b && offset === 4) log += arguments.length;
  if (n === 3) log += "f";
  return new Int8Array(0);
};
a.subarray(1);
a.subarray(1, 4);
log === "23f";
