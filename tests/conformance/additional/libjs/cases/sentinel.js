(() => {
  const sentinel = {};
  const key = {
    toString() {
      throw sentinel;
    },
  };
  try {
    "foo"[key];
  } catch (e) {
    return e === sentinel;
  }
  return false;
})();
