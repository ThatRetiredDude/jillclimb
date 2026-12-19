try {
  w.write();
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
if (view[0] !== 41) throw 2;
view[0] = 42;
