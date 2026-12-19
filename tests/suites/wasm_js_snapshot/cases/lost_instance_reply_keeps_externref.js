try {
  make(first, original);
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
make(second, later);
