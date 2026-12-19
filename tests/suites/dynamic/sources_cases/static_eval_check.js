// Arrows and nested direct eval inherit the restriction across restore.
(() => {
  const { C, secret } = saved;
  for (const text of ["arguments", "eval('arguments')", "() => arguments"]) {
    try {
      C.read(text);
      return false;
    } catch (error) {
      if (!(error instanceof SyntaxError)) return false;
    }
  }
  return C.rejected === true && secret() === 42 && C.literal === 41
    && C.normal(42) === 42 && C.method(42) === 42;
})();
