let order = 0;
let list = {
  get length() {
    order = order * 10 + 1;
    return 1;
  },
  get 0() {
    order = order * 10 + 2;
    return 42;
  },
};
let arrow = () => 0;
function C(n) {
  order = order * 10 + 3;
  this.n = n;
  this.target = new.target;
}
function D() {
  throw 99;
}
