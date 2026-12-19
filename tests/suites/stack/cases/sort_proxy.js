// Sorting through an empty proxy handler must skip missing indices.
const sparse = new Proxy({ length: 2 }, {});
Array.prototype.sort.call(sparse) === sparse && !(0 in sparse)
  && !(1 in sparse);
