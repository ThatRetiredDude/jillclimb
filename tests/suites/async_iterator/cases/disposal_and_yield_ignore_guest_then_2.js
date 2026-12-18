const obj = {
  return() {
    return d.promise;
  },
};
obj.finish = w[Symbol.asyncDispose];
obj.finish().then(n => {
  if (n === undefined) trace = trace * 10 + 1;
});
w.next().then(x => {
  trace = trace * 10 + x.value;
});
d.resolve(2);
