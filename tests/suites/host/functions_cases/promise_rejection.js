let result;
const reason = {};
const thenable = {
  then: function(yes, no) {
    no(reason);
    yes(1);
  },
};
Promise.resolve(thenable).then(null, e => {
  result = e === reason;
});
