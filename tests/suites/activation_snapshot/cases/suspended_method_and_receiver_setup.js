class Parent {
  read() {
    return this.id;
  }
}
class Child extends Parent {
  #count = 2;
  constructor() {
    super();
    this.id = 7;
  }
  *walk(scale = this.#count) {
    yield () => this.#count++;
    return scale * (super.read() + this.#count);
  }
}
let obj = new Child(), iter = obj.walk();
true;
