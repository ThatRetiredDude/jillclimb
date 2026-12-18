class C {
             #x;
             method(o, a, b) {
                 if (!(#\u0078 in o)) return;
                 o.#x = a;
                 o.#x += a;
                 o.#x ||= b;
                 o.#x++;
                 --o.#x;
                 ([o.#x = a] = b);
                 ({ value: o.#x } = b);
                 for (o.#x of b) {}
                 for (o.#x in b) {}
                 return o?.#\u0078?.(a);
             }
         }