let t = (function() {}).bind(null);
let count = 0;
let body = {
  toString() {
    count++;
    return "return 3";
  },
};
Object.defineProperty(t, "prototype", {
  get() {
    if (this !== t) throw -1;
    count += 10;
    if (count === 11) throw 777;
    return false;
  },
});
let first = false;
try {
  Reflect.construct(Function, ["return )"], t);
} catch (e) {
  first = e instanceof SyntaxError && count === 0;
}
let second = false;
try {
  Reflect.construct(Function, [body], t);
} catch (e) {
  second = e === 777 && count === 11;
}
let f = Reflect.construct(Function, [body], t);
first && second && count === 22 && f() === 3
  && Object.getPrototypeOf(f) === Function.prototype;
