let child = Object.create(new Proxy({ 0: 1 }, {})), count = 0;
Object.defineProperty(child, 0, { value: 2 });
for (let k in child) count++;
count === 0;
