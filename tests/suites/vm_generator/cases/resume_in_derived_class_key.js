let seen = "";
function* define() {
  const value = "outer";
  try {
    const value = "inner";
    class C extends Object {
      #x = 3;
      [yield value]() {
        return this.#x;
      }
    }
    return new C().key();
  } finally {
    seen += value;
  }
}
const normal = define(), returned = define(), thrown = define();
normal.next();
returned.next();
thrown.next();
const first = normal.next("key"), second = returned.return(42);
let caught;
try {
  thrown.throw(7);
} catch (e) {
  caught = e;
}
first.done && first.value === 3 && second.done && second.value === 42
  && caught === 7 && seen === "outerouterouter";
