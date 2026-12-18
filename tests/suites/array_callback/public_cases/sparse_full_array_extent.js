const a = new Array(4294967295);
const p = Object.create(Array.prototype);
Object.defineProperty(p, "3000000000", {
  get() {
    return this === a ? 3 : -1;
  },
});
a[4294967294] = 8;
a[700000000] = 1;
a[900000000] = 9;
a["0900000000"] = -2;
a["4294967295"] = -3;
let result = 0;
a.forEach((x, i) => {
  result = 10 * result + x;
  if (i === 700000000) {
    Object.setPrototypeOf(a, p);
    delete a[900000000];
    a[800000000] = 2;
  }
  if (i === 3000000000) {
    delete a[4294967294];
    p[4294967294] = 4;
  }
});
result;
