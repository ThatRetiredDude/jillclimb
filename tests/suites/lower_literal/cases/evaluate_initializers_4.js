let p = { x: 11 };
let o = { "\x5f_proto__": p, ["__proto__"]: 22 };
o.x + o.__proto__;
