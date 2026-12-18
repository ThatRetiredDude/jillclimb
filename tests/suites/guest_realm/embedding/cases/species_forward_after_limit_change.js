const receiver = {};
let callbackError;
function record(failed) {
  return function(value) {
    "use strict";
    if (
      this === (failed ? receiver : undefined) && arguments.length === 1
      && value === token && failed === reject
    ) ++delivered;
    try {
      child();
    } catch (e) {
      callbackError = e;
    }
  };
}
source.constructor = {
  [Symbol.species]: function(executor) {
    executor(record(false), record(true).bind(receiver));
    return product;
  },
};
source.then(handler) === product;
