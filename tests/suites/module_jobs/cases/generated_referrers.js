globalThis.loads = 0;
globalThis.a = eval("()=>import(\"dep\")");
globalThis.b = Function("return import(\"dep\")");
globalThis.nested = eval("()=>(0,eval)('()=>import(\"dep\")')");
