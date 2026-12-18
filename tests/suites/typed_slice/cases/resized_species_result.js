const source = new Int8Array([11]);
const bytes = new ArrayBuffer(4, { maxByteLength: 6 });
const target = new Uint16Array(bytes, 2, 1);
let calls = 0, thrown = false, rejected = false;
source.constructor = {
  [Symbol.species]: function() {
    calls++;
    if (calls === 1) {
      bytes.resize(2);
      throw target;
    }
    if (calls === 3) bytes.resize(4);
    return target;
  },
};
try {
  source.slice();
} catch (e) {
  thrown = e === target;
}
try {
  source.subarray(0, 0);
} catch (e) {
  rejected = e instanceof TypeError;
}
const copy = source.slice();
thrown && rejected && calls === 3 && copy === target && target[0] === 11;
