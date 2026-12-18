const bytes = new ArrayBuffer(8, { maxByteLength: 10 });
const a = new Uint16Array(bytes);
const target = new Uint16Array([71, 72]);
let requested;
a.constructor = {
  [Symbol.species]: function(n) {
    requested = n;
    bytes.resize(3);
    return target;
  },
};
const result = a.slice(2);
requested === 2 && a.length === 1 && result === target
  && target[0] === 71 && target[1] === 72;
