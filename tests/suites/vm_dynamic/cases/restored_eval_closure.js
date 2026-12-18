let make = () =>
  class {
    #n = 1;
    static read = eval("o => #n in o && ++o.#n");
    capture() {
      return eval("o => #n in o && ++o.#n");
    }
  };
let C = make(),
  D = make(),
  a = new C(),
  b = new D(),
  read = C.read,
  alias = read;
