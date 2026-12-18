(() => {
  const sentinel = {};
  const key = {
    toString() {
      throw sentinel;
    },
  };
  try {
    ({ [key]: 1 });
  } catch (e) {
    return e === sentinel;
  }
  return false;
})();
