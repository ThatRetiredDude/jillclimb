const s = new AsyncDisposableStack();
s.use(null);
s.disposeAsync();
