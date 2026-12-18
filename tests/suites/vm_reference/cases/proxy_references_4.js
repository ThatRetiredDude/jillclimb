var p = new Proxy(
  {},
  {
    set() {
      return false;
    },
    deleteProperty() {
      return false;
    },
  },
);
(p.x = 5) === 5 && (delete p.x) === false;
