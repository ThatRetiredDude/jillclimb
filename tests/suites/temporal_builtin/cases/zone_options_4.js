try {
  early.getTimeZoneTransition({
    direction: {
      toString: function() {
        throw dt;
      },
    },
  });
} catch (e) {
  err = e;
}
err === dt;
