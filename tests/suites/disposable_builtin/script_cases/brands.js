const s = new DisposableStack(), a = new AsyncDisposableStack();
let n = 0;
try {
  DisposableStack();
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.use.call(s, null);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  s.dispose.call(a);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  s.use(1);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.defer({});
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  s.adopt(1);
} catch (e) {
  if (e instanceof TypeError) n++;
}
a.move();
try {
  a.defer(1);
} catch (e) {
  if (e instanceof ReferenceError) n++;
}
try {
  a.use(null);
} catch (e) {
  if (e instanceof ReferenceError) n++;
}
try {
  a.move();
} catch (e) {
  if (e instanceof ReferenceError) n++;
}
a.disposed && !s.disposed && n === 9;
