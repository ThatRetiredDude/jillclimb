let proto = {};
let count = 0;
function make(depth) {
  let t = (function() {}).bind(null);
  Object.defineProperty(t, "prototype", {
    get() {
      count++;
      if (depth && make(depth - 1)() !== depth - 1) throw -1;
      return proto;
    },
  });
  return Reflect.construct(Function, ["return " + depth], t);
}
let f = make(12);
count === 13 && f() === 12 && Object.getPrototypeOf(f) === proto;
