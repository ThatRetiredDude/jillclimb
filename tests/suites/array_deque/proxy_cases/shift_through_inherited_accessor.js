let a = new Array(2), trace = "";
let p = {
  get 0() {
    trace += "first";
    return 8;
  },
};
Object.setPrototypeOf(a, p);
Object.defineProperty(a, 1, {
  configurable: true,
  get() {
    trace += "next";
    return 9;
  },
});
let shift = Array.prototype.shift, rejected = false;
try {
  shift.call(a);
} catch (e) {
  rejected = e instanceof TypeError;
}
let intact = a.length === 2 && Object.hasOwn(a, 1) && !Object.hasOwn(a, 0);
Object.defineProperty(p, 0, {
  set(v) {
    if (this !== a) throw 1;
    trace += "set" + v;
  },
});
rejected && intact && trace === "firstnext" && shift.call(a) === 8
  && trace === "firstnextfirstnextset9" && !Object.hasOwn(a, 1)
  && a.length === 1;
