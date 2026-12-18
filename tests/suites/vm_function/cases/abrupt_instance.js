let n = 0, saved, caught = false;
class C {
  set x(v) {
    n = 100;
  }
  x = (saved = this, ++n);
  x = ++n;
  empty;
  y = missing;
  z = ++n;
  constructor(t = ++n) {}
}
try {
  new C();
} catch (e) {
  caught = e.name === "ReferenceError";
}
caught && saved.x === 2 && ("empty" in saved) && !("y" in saved) && n === 2;
