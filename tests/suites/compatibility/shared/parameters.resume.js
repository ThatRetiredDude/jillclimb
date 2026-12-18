// Writes through arguments and through a closure must reach distinct live cells.
const saved = innerArgs[0] === 41 && readInner() === 41 && outerArgs[0] === 42;
innerArgs[0] = 51;
writeOuter(52);
saved && readInner() === 51 && outerArgs[0] === 52;
