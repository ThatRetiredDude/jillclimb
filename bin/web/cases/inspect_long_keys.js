{
  const p = "x".repeat(120);
  globalThis[p + "a"] = { n: 1 };
  globalThis[p + "b"] = { n: 2 };
  globalThis[p.repeat(5)] = {};
}
