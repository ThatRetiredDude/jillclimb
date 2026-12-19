waiter.async && notify() === 1 && Atomics.notify(view, 0, 1) === 0;
