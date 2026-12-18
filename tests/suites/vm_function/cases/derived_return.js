let hits = 0, value = {}, errors = 0;
class A extends null {
  x = ++hits;
  constructor(v) {
    return v;
  }
}
try {
  new A();
} catch (e) {
  if (e.name === "ReferenceError") errors++;
}
try {
  new A(1);
} catch (e) {
  if (e.name === "TypeError") errors++;
}
try {
  new (class extends null {})();
} catch (e) {
  if (e.name === "TypeError") errors++;
}
new A(value) === value && hits === 0 && errors === 3;
