var v = {
  valueOf() {
    trace++;
    return true;
  },
};
try {
  var prior = Atomics.xor(u, 0, v);
  prior;
} catch (_) {
  0;
}
