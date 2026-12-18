let matches = "012".matchAll(/(?<n>[0-9])/g);
matches.next();
let bytes = new ArrayBuffer(16);
let writer = new DataView(bytes);
let reader = new BigUint64Array(bytes);
let text;
BigInt.prototype.toString = function() {
  throw 7;
};
Promise.resolve(18446744073709551616n).then(function(base) {
  text = "xx".replaceAll("x", function(part, offset) {
    let digit = matches.next().value.groups.n;
    let value = base + BigInt(digit);
    writer.setBigUint64(8 * offset, value, true);
    return value;
  });
});
