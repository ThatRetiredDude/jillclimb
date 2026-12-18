import value from './root.js' with {type:'text'}; globalThis.once = true;
                  if (!value.startsWith('import value') || !value.endsWith('throw 1;')) throw 1;