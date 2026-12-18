let box, trace = "", sentinel = {}, caught;
Object.defineProperties(Number.prototype, {
  length: {
    get() {
      if (arguments.length || this.valueOf() !== 7) throw 1;
      box = this;
      trace += "L";
      return 1;
    },
  },
  0: {
    get() {
      "use strict";
      if (arguments.length) throw 2;
      if (this === 7) {
        trace += "p";
        return 42;
      }
      if (this === undefined) {
        trace += "u";
        throw sentinel;
      }
      if (this !== box) throw 3;
      trace += "b";
      return Reflect.get(Number.prototype, 0, 7);
    },
  },
});
let direct = (7)[0], boxed = Array.prototype.at.call(7, 0);
try {
  Reflect.get(Number.prototype, 0, undefined);
} catch (e) {
  caught = e;
}
direct === 42 && boxed === 42 && typeof box === "object"
  && caught === sentinel && trace === "pLbpu";
