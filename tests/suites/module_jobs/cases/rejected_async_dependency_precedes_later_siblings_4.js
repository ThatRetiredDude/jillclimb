import("dep").catch(e => {
  globalThis.caught = e;
});
