globalThis.effects = 0;
let a, b, c;
const load = s => import(s);
load("dep").then(m => a = m);
load("de" + "p").then(m => b = m);
