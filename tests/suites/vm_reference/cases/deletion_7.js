let k = Symbol();
let p = {};
p[k] = 1;
let o = Object.create(p);
o[k] = 2;
delete o[k] && delete o[k] && o[k] === 1;
