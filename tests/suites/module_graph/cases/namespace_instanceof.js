const target = () => {}, outer = target.bind(null), item = {};
Object.setPrototypeOf(target, ns);
export const first = 0;
fails(() => item instanceof outer, ReferenceError);
export let prototype = Object.prototype;
if (!(item instanceof outer)) throw 2;
prototype = {};
if (item instanceof outer) throw 3;
