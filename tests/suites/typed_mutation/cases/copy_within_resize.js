let b = new ArrayBuffer(5, { maxByteLength: 8 }),
  a = new Uint8Array(b),
  order = "";
a.set([2, 4, 6, 8, 10]);
function arg(k, n, size) {
  return {
    valueOf() {
      order += k;
      b.resize(size);
      return n;
    },
  };
}
let r = a.copyWithin(arg("t", -4, 6), arg("s", 0, 6), arg("e", 5, 3));
r === a && a[1] === 2 && a[2] === 4 && order === "tse";
