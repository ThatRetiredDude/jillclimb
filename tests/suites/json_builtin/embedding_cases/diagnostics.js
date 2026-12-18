function offset(source, expected) {
  try {
    JSON.parse(source);
  } catch (e) {
    return e instanceof SyntaxError
      && e.message === "invalid JSON at byte " + expected;
  }
  return false;
}
var obj = {}, cyclic = false;
obj.self = obj;
try {
  JSON.stringify(obj);
} catch (e) {
  cyclic = e instanceof TypeError && /cyclic/i.test(e.message);
}
cyclic && offset("", 0) && offset("\"🐛\" x", 7) && offset("[\"\ud800\";]", 7);
