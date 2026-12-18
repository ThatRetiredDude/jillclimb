try {
  import({
    toString() {
      throw 1;
    },
  }).catch(() => 0);
} catch (e) {}
