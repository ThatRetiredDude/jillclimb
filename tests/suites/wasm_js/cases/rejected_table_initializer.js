(() => {
  for (const initial of [0, 1, 2]) {
    try {
      new WebAssembly.Table({ element: "anyfunc", initial }, () => {});
      return false;
    } catch (error) {
      if (!(error instanceof TypeError)) return false;
    }
  }
  try {
    new WebAssembly.Table(
      { element: "anyfunc", initial: 10_000_001 },
      () => {},
    );
    return false;
  } catch (error) {
    return error instanceof RangeError;
  }
})();
