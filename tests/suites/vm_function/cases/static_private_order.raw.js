class C {
            static before = #empty in this;
            static #empty;
            static #self = #self in this;
            static #Inner = class { static seen=this.name };
            #\u{1d49c}=()=>this;
            name(){return this.#\u{1d49c}.name}
            static check(){return !this.before && this.#empty===undefined &&
                (#empty in this) && !this.#self && this.#Inner.seen==='#Inner' }
        }
        C.check() && (new C).name()==='#\u{1d49c}' && !('#empty' in C)