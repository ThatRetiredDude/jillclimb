import.source({
  toString() {
    return "dep";
  },
  get with() {
    throw 1;
  },
});
