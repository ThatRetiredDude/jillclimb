// Both 14-parameter tag binaries hash to 0xffffffff in the definition cache.
const left =
  "f64 f32 f64 i32 f32 externref externref f64 i32 f32 i64 i32 i32 i64".split(
    " ",
  );
const right = "i32 externref i64 i32 i64 f32 i64 f64 i64 i64 f64 i64 f64 f32"
  .split(" ");
const a = new WebAssembly.Tag({ parameters: left });
const b = new WebAssembly.Tag({ parameters: right });
