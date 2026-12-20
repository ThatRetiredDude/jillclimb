const stats = TypeScriptCompileTest.compileTest(b.tsConfig, b.fileData);
const text = stats.diagnostics.join("\n");
let hash = 0;
for (let i = 0; i < text.length; ++i)
  hash = (31 * hash + text.charCodeAt(i)) >>> 0;
