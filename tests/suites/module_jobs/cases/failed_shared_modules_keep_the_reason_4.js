import("dep").catch(error => {
  globalThis.caught = error;
});
