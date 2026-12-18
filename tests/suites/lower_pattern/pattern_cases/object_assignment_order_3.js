let n = 0;
const { x = ++n, y = ++n } = { x: null };
x === null ? y : 0;
