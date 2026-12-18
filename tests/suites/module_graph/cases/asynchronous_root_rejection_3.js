try {
  await {
    then(resolve, reject) {
      reject(1);
    },
  };
} finally {
  await 0;
  throw marker;
}
