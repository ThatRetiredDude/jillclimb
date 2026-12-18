const list = new AsyncDisposableStack();
list.defer(pair.resolve);
list.disposeAsync();
