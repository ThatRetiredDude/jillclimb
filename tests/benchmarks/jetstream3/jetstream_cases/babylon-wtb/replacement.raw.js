const ast = {{match}}
if (ast.program.end !== payload.length) throw Error();
return ast.program.body.length;