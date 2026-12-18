let stop = {};
let seen = false;
try {
  new D("en", {
    get style() {
      throw stop;
    },
    get type() {
      throw 42;
    },
  });
} catch (e) {
  seen = e === stop;
}
seen && !("languageDisplay" in f.resolvedOptions()) && f.of("qx") === undefined;
