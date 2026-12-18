class C {
            #x=2;
            #f=function(n){return this.#x+n};
            run() {
                let i=0;
                null?.#f(i++);
                let r=(this.#\u0066)(1) + this?.#f?.(3);
                this.#f = undefined;
                this.#f?.(i++);
                return r + i;
            }
        } new C().run()