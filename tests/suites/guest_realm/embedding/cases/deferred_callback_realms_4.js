let reverse;
let cb = new other.Proxy(function() {}, {
  apply(t, r, args) {
    reverse = args instanceof Array && args[0] === 5;
  },
});
other.Promise.reject(5).catch(cb);
reverse === undefined;
