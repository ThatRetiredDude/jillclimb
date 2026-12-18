const ex = new WebAssembly.Exception(tag, [good, later]);
ex.getArg(tag, 0) === good && ex.getArg(tag, 1) === 42 && count === 1
  && rejects(() => new WebAssembly.Exception(tag, [bad, later]), TypeError)
  && count === 1;
