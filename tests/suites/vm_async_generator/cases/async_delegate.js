const value = Promise.resolve(8), token = {}, seen = {};
const inner = {
  [Symbol.asyncIterator]() {
    return this;
  },
  next() {
    return Promise.resolve({ done: false, value });
  },
  throw(e) {
    if (e === token) seen.thrown = true;
    return { value: 4 };
  },
  return(n) {
    seen.input = n;
    return { done: true, value: 6 };
  },
};
const it = (async function*() {
  yield* inner;
})();
it.next().then(r => seen.first = r.value === value && !r.done);
it.return(Promise.reject(token)).then(r =>
  seen.second = r.value === 4 && !r.done
);
it.return(Promise.resolve(5)).then(r => seen.last = r.value === 6 && r.done);
