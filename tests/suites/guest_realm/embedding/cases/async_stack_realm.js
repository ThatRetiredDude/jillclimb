const other = create(), stack = new AsyncDisposableStack();
const method = other.AsyncDisposableStack.prototype.disposeAsync;
let caught, wrong, receiver;
const x = {
  [Symbol.asyncDispose]() {
    receiver = this;
    throw 7;
  },
};
stack.use(x);
stack.defer(() => other.Promise.reject(3));
const result = method.call(stack);
result.catch(e => {
  caught = e;
});
method.call(new DisposableStack()).catch(e => {
  wrong = e;
});
stack.disposed && result instanceof other.Promise
  && !(result instanceof Promise)
  && receiver === undefined && caught === undefined && wrong === undefined;
