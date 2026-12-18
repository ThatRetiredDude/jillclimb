const bytes = new ArrayBuffer(12, { maxByteLength: 16 });
const a = new Uint16Array(bytes, 2);
let log = "", nested;
a.constructor = {
  [Symbol.species]: function(first, offset) {
    if (first === bytes) {
      log += "V" + offset + arguments.length;
      return new Uint16Array(first, offset);
    }
    log += "S" + first;
    nested = a.subarray(-1);
    nested[0] = 44;
    return new Uint16Array([7, 8, 9]);
  },
};
const start = {
  valueOf() {
    log += "A";
    bytes.resize(8);
    return -3;
  },
};
const end = {
  valueOf() {
    log += "B";
    return -1;
  },
};
const copy = a.slice(start, end);
bytes.resize(12);
log === "ABS2V62" && nested.buffer === bytes && nested.length === 3
  && a[2] === 44 && copy[0] === 44 && copy[1] === 8 && copy[2] === 9;
