try {
  make();
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
make();
