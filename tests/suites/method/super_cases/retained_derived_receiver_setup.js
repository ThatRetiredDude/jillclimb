let bases = 0, fields = 0;
class Base {
  constructor() {
    this.target = new.target;
    ++bases;
  }
}
class Derived extends Base {
  #value = ++fields;
  constructor(get = () => this) {
    return { get, bind: () => super(), read: () => this.#value };
  }
}
class Child extends Derived {}
const handles = new Child();
