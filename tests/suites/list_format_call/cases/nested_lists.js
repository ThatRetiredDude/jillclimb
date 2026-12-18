const f = new Intl.ListFormat();
function recurse(n) {
  if (n === 0) return "ok";
  let done = false;
  const xs = {
    [Symbol.iterator]() {
      return this;
    },
    next() {
      if (done) return { done: true };
      done = true;
      return { value: recurse(n - 1) };
    },
  };
  return f.format(xs);
}
let result;
try {
  result = recurse(120);
} catch (e) {
  result = "caught";
}
result === "ok";
