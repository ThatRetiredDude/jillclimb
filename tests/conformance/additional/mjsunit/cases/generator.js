(() => {
  const g = (function*() {})();
  try {
    g.throw(23);
  } catch (e) {
    return e === 23;
  }
  return false;
})();
