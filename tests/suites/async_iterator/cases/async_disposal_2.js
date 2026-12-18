let log = 0, d = Promise.withResolvers();
let obj = {
  return() {
    if (arguments.length === 0) log = 1;
    return d.promise;
  },
};
obj.dispose = w[Symbol.asyncDispose];
obj.dispose(9).then(x => {
  if (x === undefined) log += 2;
});
