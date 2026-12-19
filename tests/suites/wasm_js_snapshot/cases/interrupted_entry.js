try {
  w.write();
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
if (b.byteLength !== 0) throw 4;
