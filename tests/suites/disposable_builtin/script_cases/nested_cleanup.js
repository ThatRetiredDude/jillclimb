const root = new DisposableStack();
let top = root, n = 0;
for (let i = 0; i < 160; ++i) top = top.use(new DisposableStack());
top.defer(function() {
  n++;
});
try {
  root.dispose();
} catch (e) {
  n = -1;
}
n;
