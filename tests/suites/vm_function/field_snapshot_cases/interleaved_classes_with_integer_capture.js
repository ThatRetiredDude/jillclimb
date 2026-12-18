let X, n = 18446744073709551617n, track = 0;
let C = class {
  a = (track = track * 10 + 1, n);
  [
    (X = class {
      x = (track = track * 10 + 3, -n);
      y = n + 1n;
    },
      "b")
  ] = (track = track * 10 + 2, new X());
  a = (track = track * 10 + 4, this.a + this.b.y);
};
