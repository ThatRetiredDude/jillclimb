const b = new ArrayBuffer(2, { maxByteLength: 3 });
const a = new Uint8Array(b);
a[0] = 6;
a[1] = 1;
Object.defineProperty(a, "length", { value: 3 });
const copy = Array.prototype.toSorted.call(a);
let refused = false;
try {
  Array.prototype.sort.call(a, (x, y) => {
    b.resize(3);
    return x - y;
  });
} catch (e) {
  refused = e instanceof TypeError;
}
refused && a[0] === 1 && a[1] === 6 && a[2] === 0
  && copy[0] === 1 && copy[1] === 6 && copy[2] === undefined && (2 in copy);
