let failures = 0;
try {
  script("new.target");
} catch (e) {
  if (e instanceof SyntaxError) failures++;
}
try {
  script("var leak; let lex=2;");
} catch (e) {
  if (e instanceof SyntaxError) failures++;
}
try {
  script("throw globalThis");
} catch (e) {
  if (e === globalThis) failures++;
}
try {
  script(0);
} catch (e) {
  if (e instanceof TypeError) failures++;
}
failures === 4 && !("leak" in globalThis) && !delete v
  && !Object.getOwnPropertyDescriptor(globalThis, "v").configurable
  && v + lex === 42;
