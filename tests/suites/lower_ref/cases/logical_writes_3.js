let a = { x: 0 }, n = 0;
a.x ??= ++n;
let v = (a.x ||= n += 3);
a.x * 100 + v * 10 + n;
