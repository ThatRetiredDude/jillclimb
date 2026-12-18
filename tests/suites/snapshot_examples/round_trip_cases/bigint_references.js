let n = BigInt("-18446744073709551617");
let obj = { n: n };
Promise.resolve(n).then(v => {
  obj.settled = v;
});
n;
