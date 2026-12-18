const Original = TypeError;
const reason = {};
TypeError = function() {
  throw 0;
};
const e = new Original(42, { cause: reason });
Error.isError(e) && !Error.isError(Original.prototype)
  && e.cause === reason && Object.getPrototypeOf(e) === Original.prototype
  && String(e) === "TypeError: 42";
