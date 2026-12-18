import("dep").then(m => {
  m.inc();
  globalThis.same = m === ns;
});
