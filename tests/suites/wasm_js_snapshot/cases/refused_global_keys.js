const table = new WebAssembly.Table({ element: "externref", initial: 1 }, null);
const global = new WebAssembly.Global({ value: "externref" }, null);
let denied = 0;
for (let i = 0; i < 32; ++i) {
  try {
    new WebAssembly.Global({ value: "externref" }, {});
  } catch (e) {
    if (e instanceof RangeError) ++denied;
  }
}
const token = {};
table.set(0, token);
denied === 32 && global.value === null && table.get(0) === token;
