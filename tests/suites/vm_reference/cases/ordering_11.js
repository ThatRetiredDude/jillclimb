let v = 0;
let o = {
  get p() {
    return v;
  },
  set p(n) {
    v = n;
  },
};
o.p = 2;
o.p += 3;
v === 5;
