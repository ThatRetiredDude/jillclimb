class A {
  #x = 42;
  read() {
    return this.#x;
  }
}
let a = new A();
a;
