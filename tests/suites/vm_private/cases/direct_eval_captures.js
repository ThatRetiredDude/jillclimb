function make(n) {
  return class {
    #x = n;
    capture() {
      return eval("o=>#x in o ? ++o.#x : 0");
    }
    read() {
      return (() => eval("this.#\\u0078"))();
    }
    inner() {
      return eval("new (class { #x=9; read(){return this.#x} })().read()");
    }
  };
}
let A = make(3), B = make(5), a = new A(), b = new B(), add = a.capture();
add(a) === 4 && add(b) === 0 && a.read() === 4 && b.read() === 5
  && a.inner() === 9;
