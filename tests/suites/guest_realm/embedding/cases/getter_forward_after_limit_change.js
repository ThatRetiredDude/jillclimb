Object.defineProperty(token, "then", {
  get() {
    entered = true;
  },
});
source.then(handler).catch(e => {
  if (reject ? e === token : e instanceof RangeError) ++delivered;
});
true;
