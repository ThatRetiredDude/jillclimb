new Benchmark().runIteration(0).then(
  results => {
    if (results.length !== 10000) return false;
    for (let i = 0; i < results.length; i++) {
      if (!(i in results) || results[i] !== undefined) return false;
    }
    return true;
  },
);
