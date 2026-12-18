const b = new ArrayBuffer(4, { maxByteLength: 4 });
const fixed = new Uint8Array(b, 2, 2);
let calls = 0;
const from = {
  valueOf() {
    ++calls;
    return 0;
  },
};
function rejected(receiver) {
  try {
    Uint8Array.prototype.indexOf.call(receiver, 0, from);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
const invalid = rejected(null) && rejected(new Proxy(fixed, {}));
b.resize(3);
const short = rejected(fixed);
b.resize(4);
invalid && short && calls === 0 && fixed.indexOf(0, from) === 0 && calls === 1;
