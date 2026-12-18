const src = [10, 2, 1];
const copy = src.toSorted();
const same = src.sort((a, b) => a - b);
copy !== src && same === src && copy[1] === 10 && src[1] === 2;
