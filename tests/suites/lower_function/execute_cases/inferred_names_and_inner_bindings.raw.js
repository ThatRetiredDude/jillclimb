function inspect(
        C = ((class { static seen = this.name; static read() { return C } })),
        f = (function Inner() { return Inner })
    ) {
        const saved = C, original = f, key = Symbol('read');
        const object = { [key]: (() => saved.read()), indirect: (0, function(){}) };
        C = 42;
        f = null;
        return saved.seen === 'C' && original.name === 'Inner' && original() === original &&
            object[key].name === '[read]' && object[key]() === 42 && object.indirect.name === '';
    } inspect()