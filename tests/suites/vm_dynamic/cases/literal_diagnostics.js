const Original = SyntaxError;
let called = 0;
SyntaxError = function() {
  called++;
};
Object.defineProperty(Original.prototype, "message", {
  set(v) {
    called++;
  },
});
[
  ['"\\xGG"', "invalid string escape"],
  ["'unfinished", "unterminated string or template"],
  ["/a{4,1}/", "invalid quantifier"],
  ["/]hidden/u", "invalid atom character"],
  ["/(/", "unterminated RegExp group"],
].every(([source, reason]) =>
  [() => eval(source), () => Function(source)].every(create => {
    try {
      create();
    } catch (e) {
      return e instanceof Original && e.message === reason;
    }
    return false;
  })
) && called === 0;
