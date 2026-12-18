class Outer {
  #x = 1;
  make() {
    let capture;
    class Inner extends (capture = () => [Inner, this.#x], Object) {
      static #x = 2;
      static ok = capture()[0] === Inner && capture()[1] === 1 && this.#x === 2;
    }
    return Inner.ok;
  }
}
(new Outer()).make();
