function reject(e) {
  if (e instanceof TypeError) count++;
}
p.revoke();
w.next().then(x => {
  if (x.value === 5) count++;
});
w.return().then(undefined, reject);
w[Symbol.asyncDispose].call(i).then(undefined, reject);
