let reason = {}, caught, dst = {};
try {
  Object.assign(
    dst,
    {
      a: 1,
      get x() {
        throw reason;
      },
    },
    { y: 2 },
  );
} catch (e) {
  caught = e;
}
caught === reason && Object.keys(dst).length === 1 && dst.a === 1
  && Object.values({ z: 3 })[0] === 3;
