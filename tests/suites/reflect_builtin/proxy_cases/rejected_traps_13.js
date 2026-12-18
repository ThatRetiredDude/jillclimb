Reflect.ownKeys(new Proxy([], {
  ownKeys() {
    return [];
  },
}));
