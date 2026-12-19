const args = Array(1024).fill("0".repeat(16384) + "65");
const expected = "A".repeat(args.length);
String.fromCharCode(...args) === expected
  && String.fromCodePoint(...args) === expected;
