const pair = Proxy.revocable((function C() {}).bind(null), () => 1);
pair.proxy;
