let left = 256;
let finalValue = 0;
const t = {
  then: function(yes, no) {
    left = left - 1;
    if (left === 0) yes(17);
    else yes(t);
    no(0);
  },
};
Promise.resolve(t).then(n => {
  finalValue = n;
});
