const body = "/*" + ("x".repeat(229) + "💡\uD800").repeat(1408) + "*/";
const f = Function(body);
const expected = "function anonymous(\n) {\n" + body + "\n}";
f.toString();
