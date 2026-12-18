let x, y;
        [(x) = () => 1, y = (() => 2)] = [];
        const a = (0, () => 3);
        const b = true ? (() => 4) : null;
        x.name === '' && y.name === 'y' &&
            Object.getOwnPropertyDescriptor(a, 'name').value === '' &&
            Object.getOwnPropertyDescriptor(b, 'name').value === ''