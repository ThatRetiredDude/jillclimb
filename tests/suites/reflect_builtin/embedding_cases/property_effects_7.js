let o = { x: 9 };
Reflect.deleteProperty(o, "x") && !Reflect.has(o, "x");
