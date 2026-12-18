import("dep", {
  get assert() {
    throw 1;
  },
});
