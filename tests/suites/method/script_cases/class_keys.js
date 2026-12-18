let C = 42;
let n = 0;
try {
  C = class C {
    [++n]() {}
    static [C]() {}
    [++n]() {}
  };
} catch (e) {
  if (e.name === "ReferenceError") n += 10;
}
C === 42 && n === 11;
