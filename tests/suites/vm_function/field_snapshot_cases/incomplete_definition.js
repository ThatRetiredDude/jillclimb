let n = 0;
try {
  class C {
    [++n] = 0;
    [missing] = 1;
  }
} catch (e) {
  n += 2;
}
