const s = new AsyncDisposableStack();
let last = s, n = 0;
for (let i = 0; i < 100; ++i) last = last.use(new AsyncDisposableStack());
last.use(null);
try {
  s.disposeAsync().then(() => {
    n = 1;
  });
} catch (e) {
  n = -1;
}
n;
