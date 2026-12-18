const step = c.add;
let trace = 0;
Promise.resolve(1).then(step).then(n => {
  trace = n;
});
