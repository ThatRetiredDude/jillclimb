let owner = child();
let implicit = owner.eval("(class { field = globalThis })");
let explicit = owner.eval("(class { constructor() {} })");
let reads = 0, parent;
const get = new Proxy(function() {}, {
  apply(t, self, args) {
    reads++;
    parent = Object.getPrototypeOf(args);
    return null;
  },
});
const target = new Proxy(function() {}, { get });
owner.Array !== Array;
