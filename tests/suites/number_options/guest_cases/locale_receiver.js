var meth = Number.prototype.toLocaleString;
var hook = {
  toString: function() {
    throw false;
  },
};
var fake = Object.create(Number.prototype);
