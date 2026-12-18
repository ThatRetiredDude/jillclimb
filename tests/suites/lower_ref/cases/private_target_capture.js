class C {
  #x = 2;
  static run() {
    let a = new C(), old = a, b = new C();
    a.#x += (a = b, b.#x += 5);
    let n = old.#x * 10 + b.#x;
    a = old;
    ({ x: a.#x = 4 } = {
      get x() {
        a = b;
      },
    });
    return n * 100 + old.#x * 10 + b.#x;
  }
}
C.run();
