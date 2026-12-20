globalThis.effects = 0;
let a, b, load = s => import(s);
load("absent").catch(e => a = e);
load("dep").catch(e => b = e);
