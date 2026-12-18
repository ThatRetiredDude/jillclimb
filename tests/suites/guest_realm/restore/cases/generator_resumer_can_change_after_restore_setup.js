let a = child(), b = child();
let make = a.eval(
  "(function*(){ try { yield globalThis } finally { yield [globalThis] } })",
);
let other = b.eval("(function*(){})");
make.prototype = other.prototype;
let gen = make(), here = (function*() {}).prototype;
let start = gen.next();
let parked = here.return.call(gen, b);
Object.getPrototypeOf(start) === a.Object.prototype
  && !start.done && start.value === a && !parked.done
  && Object.getPrototypeOf(parked) === a.Object.prototype
  && parked.value instanceof a.Array && parked.value[0] === a;
