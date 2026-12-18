let reads = 0;
const source = {},
  input = {
    get next() {
      ++reads;
      return null;
    },
  };
for (let i = 0; i < 256; ++i) source["k" + i] = input;
