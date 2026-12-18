let trace = "";
const target = {
  get then() {
    trace += "g";
    return function(resolve) {
      trace += this === target ? "t" : "unexpected";
      resolve(7);
    };
  },
};
const result = Promise.resolve(target);
Object.defineProperty(target, "then", {
  get() {
    throw "second lookup";
  },
});
Promise.resolve().then(() => {
  trace += "r";
});
result;
