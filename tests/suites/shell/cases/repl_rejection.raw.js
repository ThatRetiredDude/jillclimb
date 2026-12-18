let p = Promise.reject(42);
p.catch(n => print(n)); undefined
