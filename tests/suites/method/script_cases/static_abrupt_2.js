let n = 0;
try {
  class C {
    static [++n] = ++n;
    static {
      throw n;
    }
    static [++n] = ++n;
  }
} catch (e) {
  n += e;
}
n === 6;
