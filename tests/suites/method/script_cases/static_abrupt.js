let n = 0;
try {
  class C {
    static a = ++n;
    static [C] = ++n;
  }
} catch (e) {
  if (e.name === "ReferenceError") n += 10;
}
n === 10;
