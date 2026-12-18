let trace = "";
const source = Promise.resolve(7);
const chain = source.then(x => {
  trace += "a";
  throw x;
}).then();
source.then(() => {
  trace += "b";
});
chain;
