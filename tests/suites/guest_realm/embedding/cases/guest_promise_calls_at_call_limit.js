const { promise, resolve } = Promise.withResolvers();
let called = false;
promise.constructor = {
  get [Symbol.species]() {
    called = true;
    return Promise;
  },
};
function invoke(f) {
  try {
    f(1);
  } catch (e) {
    return e;
  }
}
function direct() {
  try {
    Promise.resolve(1);
  } catch (e) {
    return e;
  }
}
let error;
try {
  promise.then();
} catch (e) {
  error = e;
}
error instanceof RangeError && !called
  && invoke(resolve) instanceof RangeError && direct() instanceof RangeError;
