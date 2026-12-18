let b = new ArrayBuffer(5, { maxByteLength: 8 }),
  a = new Uint8Array(b),
  order = "";
function arg(k, n, size) {
  return {
    valueOf() {
      order += k;
      b.resize(size);
      return n;
    },
  };
}
let result = a.fill(arg("v", 9, 8), arg("s", -3, 4), arg("e", 5, 3));
result === a && a[1] === 0 && a[2] === 9 && order === "vse";
