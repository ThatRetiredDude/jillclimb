let p = $262.createRealm().global.Promise.reject(9);
Object.setPrototypeOf(p, null);
