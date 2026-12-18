try {
  throw n - 1;
} catch (e) {
  return f(e);
}
