let saved, error;
try {
  class C {
    static x = 1;
    static x() {}
    static {
      saved = this;
    }
    static y = missing;
    static z = 3;
    static self() {
      return C;
    }
  }
} catch (e) {
  error = e.name;
}
error === "ReferenceError" && saved.self() === saved
  && saved.x === 1 && saved.y === undefined && saved.z === undefined;
