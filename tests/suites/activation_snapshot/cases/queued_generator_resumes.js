let log = "";
function* g() {
  try {
    log += yield 1;
    log += yield 2;
  } catch (e) {
    log += e;
  } finally {
    log += "f";
  }
}
let a = g(), alias = a;
a.next();
Promise.resolve("n").then(v => alias.next(v));
Promise.resolve("e").then(v => a.throw(v));
