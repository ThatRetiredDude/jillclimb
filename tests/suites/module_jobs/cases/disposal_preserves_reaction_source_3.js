const { promise, resolve } = Promise.withResolvers();
const it = {
  [Symbol.asyncDispose]: (async function*() {})()[Symbol.asyncDispose],
  return() {
    return promise;
  },
};
eval.bind(null, "globalThis.read = () => import('dep')");
