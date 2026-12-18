let ran = 0, rejected = 0;
class C {
  #x = 1;
  test() {
    try {
      eval("ran++; function unused(){return this.#absent}");
    } catch (e) {
      if (e instanceof SyntaxError) rejected++;
    }
    try {
      (0, eval)("ran++; this.#x");
    } catch (e) {
      if (e instanceof SyntaxError) rejected++;
    }
    try {
      eval?.("ran++; this.#x");
    } catch (e) {
      if (e instanceof SyntaxError) rejected++;
    }
    try {
      Function("return this.#x");
    } catch (e) {
      if (e instanceof SyntaxError) rejected++;
    }
    return eval("this.#x") === 1;
  }
}
new C().test() && rejected === 4 && ran === 0;
