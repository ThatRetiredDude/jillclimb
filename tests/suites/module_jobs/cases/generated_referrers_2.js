let values = [];
let other = Reflect.apply(Function, null, ["return import(\"dep\")"]);
a().then(v => values[0] = v);
b().then(v => values[1] = v);
nested()().then(v => values[2] = v);
other().then(v => values[3] = v);
