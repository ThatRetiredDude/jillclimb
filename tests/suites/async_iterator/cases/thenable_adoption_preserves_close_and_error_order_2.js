Object.defineProperty(i, "return", {
  get() {
    trace = trace * 10 + 5;
    return function() {
      if (this === i) trace = trace * 10 + 6;
      throw 7;
    };
  },
});
p.then(() => {
  trace = 0;
}, err => {
  if (err === reason) trace = trace * 10 + 8;
});
trace;
