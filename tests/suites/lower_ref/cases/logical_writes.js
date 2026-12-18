let n = 0;
const x = 5, y = 0;
x ||= ++n;
x ??= ++n;
y &&= ++n;
n;
