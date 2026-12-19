try {
  make(first, () => 42);
  throw 1;
} catch (e) {
  if (e !== null) throw e;
}
make(second, () => 73);
