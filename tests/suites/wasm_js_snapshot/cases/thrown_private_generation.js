try {
  w.m.grow(0n);
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
if (!old.buffer.detached) throw 2;
