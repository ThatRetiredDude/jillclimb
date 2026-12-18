const load = $262.createRealm().evalScript("() => import('./dep.js')");
print("Test262:AsyncTestComplete");
Promise.resolve().then(load);
