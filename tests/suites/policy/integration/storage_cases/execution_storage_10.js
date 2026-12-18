const re = /(x|y)+/g, original = re;
re.lastIndex = 1;
let pattern, binding, rhs;
try {
  re.compile("\\k<missing>", "v");
} catch (e) {
  pattern = e;
}
try {
  re = rhs = "x".repeat(16384);
} catch (e) {
  binding = e;
}
pattern instanceof SyntaxError && pattern.message === "invalid backreference"
  && binding instanceof TypeError
  && binding.message === "cannot reassign an immutable binding"
  && rhs.length === 16384 && original === re && re.lastIndex === 1
  && re.exec("-xy")[1] === "y" && re.lastIndex === 3;
