let log = "", prior = 1;
for (let key of ["next", "tail", "value"]) {
  Object.defineProperty(Object.prototype, key, {
    __proto__: null,
    get() {
      throw 3;
    },
    set() {
      throw 4;
    },
  });
}
try {
  prior = class {
    static x = 5;
    static {
      log += this.x;
      throw 2;
    }
    static y = (log += "bad");
  };
} catch (e) {
  log += e;
}
log === "52" && prior === 1;
