class Outer {
             static #a=5;
             #\u0062=2;
             inner() {
                 let outer=this;
                 return class {
                     #a=3;
                     sum() { return this.#a + outer.#b }
                 }
             }
             static read() { return this.#a }
         }
         let x=new Outer(), Inner=x.inner(), y=new Inner();
         Outer.read()===5 && y.sum()===5