let trace = "";
const payload = {};
const message = {
  toString() {
    trace += "M";
    return "detail";
  },
};
const options = Object.create({
  get cause() {
    if (this === options) trace += "C";
    return payload;
  },
});
const C = Object.bind(null);
const prototype = {};
Object.defineProperty(C, "prototype", {
  get: function() {
    trace += "P";
    return prototype;
  },
});
let n = 0;
const iter = {
  get next() {
    trace += "N";
    return function() {
      if (this === iter) trace += "S";
      n += 1;
      return {
        get done() {
          trace += "D";
          return n === 3;
        },
        get value() {
          trace += "V";
          return payload;
        },
      };
    };
  },
};
const source = {};
Object.defineProperty(source, Symbol.iterator, {
  get: function() {
    trace += "I";
    return function() {
      if (this === source) trace += "J";
      return iter;
    };
  },
});
const error = Reflect.construct(AggregateError, [source, message, options], C);
const field = Object.getOwnPropertyDescriptor(error, "errors");
trace === "PMCIJNSDVSDVSD" && Error.isError(error)
  && Object.getPrototypeOf(error) === prototype && error.message === "detail"
  && error.cause === payload && !field.enumerable && field.configurable
  && field.writable
  && Array.isArray(field.value) && error.errors === field.value
  && field.value.length === 2
  && field.value[0] === payload && field.value[1] === payload;
