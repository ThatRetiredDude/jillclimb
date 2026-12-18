class Base {
  constructor() {
    this.fromBase = () => new.target;
  }
}
class Child extends Base {
  constructor() {
    const self = () => this, target = () => new.target;
    let denied = false;
    try {
      self();
    } catch (e) {
      denied = e instanceof ReferenceError;
    }
    if (!denied || target() !== Child) throw 1;
    super();
    this.self = self;
    this.target = target;
  }
}
function ordinary() {
  "use strict";
  return this === undefined && new.target === undefined;
}
const v = new Child();
this === globalThis && ordinary() && v.self.call(null) === v
  && v.target() === Child && v.fromBase() === Child;
