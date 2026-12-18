try {
  d.total({
    relativeTo: "bad",
    get unit() {
      throw 44;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
