let seen = 0, saved, caught;
class C {
  x = (saved = this, ++seen);
  y = (Object.preventExtensions(this), ++seen);
  z = ++seen;
  constructor(p = ++seen) {}
}
try {
  new C();
} catch (e) {
  caught = e.name;
}
caught === "TypeError" && seen === 2 && saved.x === 1 && !("y" in saved);
