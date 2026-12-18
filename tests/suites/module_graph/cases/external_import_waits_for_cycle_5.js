globalThis.log = "";
(p => {
  p.then(() => log += "a");
  p.then(() => log += "b");
});
