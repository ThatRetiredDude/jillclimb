const d = Promise.withResolvers();
const item = {};
let ok = false;
d.promise.then(x => {
  throw x;
}).catch(e => {
  ok = e === item;
});
d.resolve;
