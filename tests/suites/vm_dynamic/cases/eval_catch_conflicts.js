let ok;
{
  let x;
  try {
    throw 1;
  } catch (x) {
    try {
      eval("var y; var x=2");
    } catch (e) {
      ok = e instanceof SyntaxError && x === 1;
    }
  }
}
ok && !("y" in globalThis);
