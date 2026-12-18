(() => {
  function* probe() {
    try {
      yield 1;
    } catch (e) {
      return e;
    }
  }
  const g = probe();
  return typeof g.throw === "function" && g.next().value === 1
    && g.throw(2).value === 2;
})();
