// Keep the original functions independently of the global property.
const { Tag, validate } = WebAssembly;
delete globalThis.WebAssembly;
