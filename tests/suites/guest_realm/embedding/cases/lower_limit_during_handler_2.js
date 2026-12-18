const source = Promise.resolve(), token = {}, product = {};
let calls = 0, delivered = 0, entered = false, handlerError;
function child() {
  entered = true;
}
function handler() {
  ++calls;
  stopCalls();
  try {
    child();
  } catch (e) {
    handlerError = e;
  }
  if (reject) throw token;
  return token;
}
function observe(promise) {
  promise.then(v => {
    if (!reject && v === token) ++delivered;
  }, e => {
    if (reject && e === token) ++delivered;
  });
}
true;
