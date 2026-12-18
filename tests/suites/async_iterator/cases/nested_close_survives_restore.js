const first = {}, second = {}, gate = Promise.withResolvers();
let trace = "", calls = 0, caught = false;
const inner = {
  next() {
    trace += "n";
    return { value: 7 };
  },
  get return() {
    trace += "g";
    return function() {
      if (this !== inner) throw 1;
      trace += "c";
      throw calls++ === 0 ? first : second;
    };
  },
};
const outer = {
  [Symbol.asyncIterator]() {
    return this;
  },
  next() {
    return { value: 7 };
  },
  get return() {
    trace += "G";
    return function() {
      if (this !== outer) throw 2;
      trace += "C";
      return gate.promise;
    };
  },
};
Array.fromAsync(outer, v => Iterator.zip([inner, inner]).some(pair => {
  trace += "s";
  return pair[0] === v && pair[1] === v;
})).catch(e => {
  trace += "r";
  caught = e === first;
});
