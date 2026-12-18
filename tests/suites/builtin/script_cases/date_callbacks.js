let log = "";
const d = new Date(0);
const month = {
  valueOf() {
    d.setTime(86400000);
    log += "m";
    return 1;
  },
};
const stored = d.setUTCMonth(month);
const o = {
  valueOf() {
    log += "v";
    return 1;
  },
  get toISOString() {
    log += "g";
    return function() {
      if (this === o) log += "i";
      return d;
    };
  },
};
const value = Date.prototype.toJSON.call(o);
value === d && stored === 2678400000 && d.getUTCDate() === 1 && log === "mvgi";
