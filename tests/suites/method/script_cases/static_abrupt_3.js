let n = 0;
try {
  class C {
    static ["prototype"] = ++n;
    static [++n] = ++n;
  }
} catch (e) {
  if (e.name === "TypeError") n += 10;
}
n === 12;
