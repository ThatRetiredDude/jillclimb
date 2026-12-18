var await = 1, received = 0;
async function make() {
  return class {
    [await "key"] = await;
  };
}
make().then(C => {
  await = 7;
  received = new C().key;
});
received;
