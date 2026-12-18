(() => {
  const key = "dead-" + (++counter);
  const cycle = {};
  cycle.self = cycle;
  saved[key] = cycle;
  delete saved[key];
  return cycle;
})();
