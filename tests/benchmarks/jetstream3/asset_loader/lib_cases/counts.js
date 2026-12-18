const counts = [];
const parse = parserIndexJS.prototype.parse;
parserIndexJS.prototype.parse = function() {
  const ast = parse.call(this);
  if (ast.type !== "File" || ast.program.type !== "Program") throw Error();
  counts.push(ast.program.body.length);
  return ast;
};
await b.runIteration(0);
