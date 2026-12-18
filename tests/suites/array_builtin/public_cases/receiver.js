let trace = 0;
let obj = {
  length: 3,
  1: 4,
  get 0() {
    trace = 1;
    return this.length;
  },
  set 0(v) {
    trace = trace * 10 + v;
    this[2] = 8;
  },
};
Array.prototype.shift.call(obj) === 3 && trace === 14 && obj[1] === 8
  && obj.length === 2;
