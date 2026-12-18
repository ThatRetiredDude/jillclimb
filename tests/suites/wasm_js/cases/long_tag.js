const parameters = new Array(128).fill("i32");
parameters[127] = "i64";
const first = new WebAssembly.Tag({ parameters });
const second = new WebAssembly.Tag({ parameters });
const values = new Array(128).fill(7);
values[127] = 42n;
const exception = new WebAssembly.Exception(first, values);
exception.is(first) && !exception.is(second)
  && exception.getArg(first, 126) === 7
  && exception.getArg(first, 127) === 42n;
