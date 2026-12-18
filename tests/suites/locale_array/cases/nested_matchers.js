function f(n) {
  if (n === 0) return true;
  const tags = n % 2 ? "en-Latn" : "en-GB";
  const list = Intl.ListFormat.supportedLocalesOf(tags, {
    get localeMatcher() {
      return f(n - 1) ? "lookup" : "invalid";
    },
  });
  return list.length === 1 && list[0] === tags;
}
let result = false;
try {
  result = f(120);
} catch (e) {}
result;
