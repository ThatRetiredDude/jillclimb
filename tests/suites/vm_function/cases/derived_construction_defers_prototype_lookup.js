let log = "", p = {};
class Parent {
  constructor() {
    log += "b";
    this.target = new.target;
  }
}
class Child extends Parent {
  x = (log += "f", 3);
  constructor() {
    log += "d";
    super();
    log += "e";
  }
}
let target = Parent.bind(null);
Reflect.defineProperty(target, "prototype", {
  get() {
    if (this !== target) throw 1;
    log += "p";
    return p;
  },
});
let child = Reflect.construct(Child, [], target);
class Replacement extends Parent {
  constructor() {
    return p;
  }
}
Reflect.construct(Replacement, [], target) === p
  && child.target === target && child.x === 3
  && Object.getPrototypeOf(child) === p && log === "dpbfe";
