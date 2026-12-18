let calls = 0,
  obj = {},
  key = {
    toString() {
      ++calls;
      return 97 * 103;
    },
  };
obj[key] = 1;
obj[9991n] += 2;
let value = obj[key];
delete obj[key] && value === 3 && calls === 3 && obj[9991] === undefined;
