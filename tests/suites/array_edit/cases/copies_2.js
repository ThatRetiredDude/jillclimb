let log = 0;
let o = {
  get length() {
    log = 1;
    return 3;
  },
  get 1() {
    throw 9;
  },
  get 0() {
    log = log * 10 + 3;
    return 3;
  },
  get 2() {
    log = log * 10 + 4;
    return 4;
  },
};
let i = {
  valueOf() {
    log = log * 10 + 2;
    return -2;
  },
};
let r = Array.prototype.with.call(o, i, 8);
log === 1234 && r.length === 3 && r[0] === 3 && r[1] === 8 && r[2] === 4;
