let log = "";
const key = {
  toString() {
    log += "k";
    return "x";
  },
};
class Base {
  get x() {
    return 41;
  }
  set x(v) {
    this.y = v;
  }
}
class Derived extends Base {
  constructor(update = () => super[(log += "u", key)]++) {
    try {
      delete super[(log += "d", key)];
    } catch (e) {
      if (e.name === "ReferenceError") log += "r";
    }
    return { update, bind: () => super() };
  }
}
const actions = new Derived();
try {
  actions.update();
} catch (e) {
  if (e.name === "ReferenceError") log += "r";
}
const receiver = actions.bind();
actions.update() === 41 && receiver.y === 42 && log === "rruk";
