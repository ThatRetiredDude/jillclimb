try {
  w.write();
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
