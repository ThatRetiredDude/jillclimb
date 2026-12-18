let count = 0;
const opts = {};
Object.defineProperty(opts, "direction", {
  get: function() {
    count++;
    return {
      toString: function() {
        count++;
        return "next";
      },
    };
  },
});
const next = early.getTimeZoneTransition(opts);
count === 2 && next.hour === 3 && next.minute === 0 && next.offset === "-04:00";
