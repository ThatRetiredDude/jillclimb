if (!Reflect.apply(outer, receiver, [receiver])) throw 2;
const copy = new outer(receiver);
if (copy[0] !== receiver || pair.proxy !== alias) throw 3;
revoke();
