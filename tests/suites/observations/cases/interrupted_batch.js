(n => {
  while (n === 2) {}
  if (globalThis.used) throw 7;
  globalThis.used = true;
  return n;
});
