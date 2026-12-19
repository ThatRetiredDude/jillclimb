// Growth past the declared maximum leaves the original view writable.
old[0] = 19;
try {
  w.m.grow(1n);
  throw new Error("missing growth error");
} catch (e) {
  if (e !== null) throw e;
}
if (old.length !== 65536) throw new Error("detached current view");
old[0] = 42;
