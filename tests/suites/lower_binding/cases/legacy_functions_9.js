var f = 0;
try {
  throw 7;
} catch (f) {
  {
    function f() {
      return 8;
    }
  }
  if (f !== 7) throw f;
}
f() === 8;
