
        let log='';
        class C {
            n=4;
            set #\u0078(v){log+='s'; this.n=v}
            get #x(){log+='g'; return this.n}
            get #once(){return 1}
            set #only(v){}
            static get #count(){return this.k}
            static set #count(v){this.k=v}
            static {this.#count=10; ++this.#count}
            run(){
                let before=this.#x++, errors=0;
                try {this.#once=7} catch(e){if(e.name==='TypeError')errors++}
                try {this.#only} catch(e){if(e.name==='TypeError')errors++}
                return before===4 && this.#x===5 && errors===2
            }
        }
        C.k===11 && (new C).run() && log==='gsg'
    