(async () => {
  try {
    await using it = gen;
  } finally {
    ++finished;
  }
})();
