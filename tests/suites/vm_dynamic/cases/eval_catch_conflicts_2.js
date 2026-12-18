let ok;
try {
  throw 1;
} catch (x) {
  {
    let x;
    try {
      eval("function x(){}");
    } catch (e) {
      ok = e instanceof SyntaxError;
    }
  }
}
ok && !("x" in globalThis);
