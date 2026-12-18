try {
  d.round({
    relativeTo: {
      get calendar() {
        throw 42;
      },
    },
    get roundingIncrement() {
      throw 43;
    },
  });
  false;
} catch (e) {
  e === 42;
}
