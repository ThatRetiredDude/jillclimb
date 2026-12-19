// A failed element conversion must not hand a private iterator to return.
(() => {
  const proto = Object.getPrototypeOf([][Symbol.iterator]());
  let observed;
  let reads = 0;
  Object.defineProperty(proto, "return", {
    configurable: true,
    get() {
      observed = this;
      ++reads;
    },
  });
  const bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
  const privateTail = () => 42;
  const sentinel = {};
  const invalid = {
    toString() {
      throw sentinel;
    },
  };
  let tag = false, module = false;
  try {
    new WebAssembly.Tag({ parameters: ["invalid", privateTail] });
  } catch (error) {
    tag = error instanceof TypeError;
  }
  try {
    new WebAssembly.Module(bytes, { builtins: [invalid, privateTail] });
  } catch (error) {
    module = error === sentinel;
  }
  delete proto.return;
  if (observed && observed.next().value === privateTail) return reads;

  // Conversions must precede the next step, and next is retrieved only once.
  let nextReads = 0, converted = 0;
  const parameters = {
    [Symbol.iterator]() {
      let n = 0;
      return {
        get next() {
          ++nextReads;
          return function() {
            if (n++ === 0)
              return {
                value: {
                  toString() {
                    ++converted;
                    return "i32";
                  },
                },
              };
            if (converted !== 1) throw sentinel;
            return { done: true };
          };
        },
      };
    },
  };
  new WebAssembly.Tag({ parameters });
  return reads === 0 && tag && module && nextReads === 1 && converted === 1;
})();
