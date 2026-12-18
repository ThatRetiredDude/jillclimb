const s = new DisposableStack(), x = {}, saved = SuppressedError;
let trace = 0, error;
s.defer(function() {
  trace = trace * 10 + 1;
  throw x;
});
s.defer(function() {
  trace = trace * 10 + 2;
  throw 2;
});
s.defer(function() {
  trace = trace * 10 + 3;
  throw undefined;
});
SuppressedError = null;
try {
  s.dispose();
} catch (e) {
  error = e;
}
s[Symbol.dispose]();
trace === 321 && s.disposed && error instanceof saved && error.error === x
  && error.suppressed instanceof saved && error.suppressed.error === 2
  && error.suppressed.suppressed === undefined;
