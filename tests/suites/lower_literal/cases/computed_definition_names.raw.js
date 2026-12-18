let k = 4; const s = Symbol('sym');
         const o = {
             [k = k + 1]: (function () {}),
             [s]: class { static seen = this.name },
             0x1f: (() => 4),
             ['a']: function kept() {},
             ['b']: class Named {},
             ['c']: (1, () => 0),
             ['__proto__']: () => 9
         };
         k === 5 && o[5].name === '5' && o[s].name === '[sym]' &&
            o[s].seen === '[sym]' && o[31].name === '31' && o.a.name === 'kept' &&
            o.b.name === 'Named' && o.c.name === '' && o.__proto__.name === '__proto__' &&
            ({ __proto__: function () {} }).name === ''