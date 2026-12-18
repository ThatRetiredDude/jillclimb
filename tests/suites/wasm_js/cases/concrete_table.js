const large = 2n ** 53n;
tab.set(0n, good);
const bounds = rejects(() => tab.grow(large, good), RangeError);
const grow = rejects(() => tab.grow(large, bad), TypeError);
const set = rejects(() => tab.set(large, bad), TypeError);
bounds && grow && set && tab.length === 1n && tab.get(0n) === good;
