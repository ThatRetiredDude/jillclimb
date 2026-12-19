try {
  w.write();
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
old[0] = 7;
if (old.byteLength !== 0) throw 2;
