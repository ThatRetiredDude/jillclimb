const table = new WebAssembly.Table({ element: "externref", initial: 1 });
const get = table.get.bind(table, {
  valueOf: eval.bind(null, "import('dep'); 0"),
});
get;
