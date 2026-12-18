var Original = RegExp;
const target = Object.bind(null);
const proto = Object.create(Original.prototype);
let trace = "";
Object.defineProperty(target, "prototype", {
  get: function() {
    trace += "P";
    return proto;
  },
});
const pattern = {
  get [Symbol.match]() {
    trace += "M";
    return true;
  },
  get source() {
    trace += "S";
    return {
      toString() {
        trace += "s";
        return "^ab$";
      },
    };
  },
  get flags() {
    trace += "F";
    return {
      toString() {
        trace += "f";
        return "ig";
      },
    };
  },
};
RegExp = null;
const clone = Reflect.construct(Original, [pattern], target);
const left = clone.test("AB");
const right = clone.test("AB");
let caught;
const marker = {};
clone.exec = function() {
  throw marker;
};
try {
  clone.test("ab");
} catch (err) {
  caught = err;
}
trace === "MSFPsf" && caught === marker && left && !right
  && Object.getPrototypeOf(clone) === proto && clone.flags === "gi"
  && clone.lastIndex === 0;
