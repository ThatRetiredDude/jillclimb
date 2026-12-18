let left = 256;
let attrs = {
  get key() {
    if (--left) go();
    return null;
  },
};
let spec = {
  toString() {
    return "dep";
  },
};
function go() {
  return import(spec, {
    get with() {
      return attrs;
    },
  });
}
go();
left;
