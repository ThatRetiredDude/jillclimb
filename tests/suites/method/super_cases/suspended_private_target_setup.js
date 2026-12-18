class Base {
  constructor(object) {
    return object;
  }
}
const make = () =>
  class extends Base {
    #value = 0;
    static read(object) {
      return object.#value;
    }
    static *assign() {
      ({ [yield 1]: target.#value = yield 2 } = {});
    }
  };
const A = make(), B = make(), original = new B({});
let target = null;
const g = A.assign();
const first = g.next();
