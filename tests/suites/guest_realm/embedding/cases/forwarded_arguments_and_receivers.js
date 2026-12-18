let other = create();
let f = other.Function("a", "return [this, arguments, a, globalThis]");
let marker = {};
let bound = Function.prototype.bind.call(f, 5, marker);
let values = {
  get length() {
    return 1;
  },
  get 0() {
    return marker;
  },
};
let result = Reflect.apply(bound, null, values);
Object.getPrototypeOf(result) === other.Array.prototype
  && Object.getPrototypeOf(result[0]) === other.Number.prototype
  && Object.getPrototypeOf(result[1]) === other.Object.prototype
  && result[1].length === 2 && result[1][1] === marker
  && result[2] === marker && result[3] === other
  && f.call(null)[0] === other && typeof other.create === "undefined";
