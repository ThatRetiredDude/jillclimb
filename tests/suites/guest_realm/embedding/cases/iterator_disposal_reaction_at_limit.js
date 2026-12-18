let closes = 0, finished = 0;
const { promise, resolve, reject } = Promise.withResolvers();
const iter = {
  [Symbol.asyncDispose]: (async function*() {})()[Symbol.asyncDispose],
  return() {
    ++closes;
    return promise;
  },
};
(async () => {
  try {
    await using resource = iter;
  } finally {
    ++finished;
  }
})();
