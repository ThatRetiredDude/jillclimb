// Reverse lookup must reuse the correct signature but create a fresh tag.
function verify(parameters, original) {
  const tag = new WebAssembly.Tag({ parameters });
  const token = {};
  const values = parameters.map(type => {
    if (type === "externref") return token;
    if (type === "i64") return 17n;
    return type === "i32" ? 19 : 23.5;
  });
  const payload = new WebAssembly.Exception(tag, values);
  return !payload.is(original)
    && values.every((v, i) => payload.getArg(tag, i) === v);
}
verify(right, b) && verify(left, a);
