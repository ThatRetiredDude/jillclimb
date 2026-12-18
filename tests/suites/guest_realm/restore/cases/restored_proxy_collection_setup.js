let other = child(), discard = {};
let proxy = new Proxy(other.Object, {});
Promise.resolve().then(proxy);
proxy;
