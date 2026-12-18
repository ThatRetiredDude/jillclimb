let order = 0;
const proto = {
  get length() {
    order = 1;
    return 4;
  },
  set length(n) {
    if (n !== 3 || 3 in this) throw 1;
    order = order * 10 + 6;
  },
  get 0() {
    order = order * 10 + 2;
    return 22;
  },
  set 0(n) {
    if (n !== 33) throw 2;
    order = order * 10 + 4;
    this[2] = 7;
  },
  get 1() {
    order = order * 10 + 3;
    return 33;
  },
  set 1(n) {
    if (n !== 7) throw 3;
    order = order * 10 + 5;
  },
};
const a = Object.create(proto);
a[3] = 8;
const b = Array.prototype.splice.call(a, 0, 1);
b.length === 1 && b[0] === 22 && a[2] === 8 && order === 123456;
