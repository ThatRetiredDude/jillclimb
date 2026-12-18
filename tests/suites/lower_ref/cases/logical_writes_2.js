let n = 0;
const x = 5;
try {
  x &&= ++n;
} catch {
  n += x;
}
n;
