const gate = Promise.withResolvers(), token = {};
let trace = "";
const source = {
  [Symbol.asyncIterator]() {
    return this;
  },
  next() {
    trace += "N";
    return { value: 1 };
  },
  return() {
    trace += "R";
    return gate.promise;
  },
};
Array.fromAsync(source, () => Promise.reject(token))
  .then(() => trace += "!", e => trace += e === token ? "E" : "?");
