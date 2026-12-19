let original = { length: 2, 0: 11, 1: 22 }, other = { length: 2, 0: 33, 1: 44 };
let result;
Array.fromAsync(original).then(a => {
  result = a;
});
original;
