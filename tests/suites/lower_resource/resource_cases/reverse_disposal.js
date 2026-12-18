let n = 0, r = {}, s = {};
r[Symbol.dispose] = () => n = n * 10 + 1;
s[Symbol.dispose] = () => n = n * 10 + 2;
{
  using a = r;
  using b = s;
  Symbol = null;
  n = 3;
}
n;
