(module
  (type $item (array i32))
  (rec
    (type $node
      (struct
        (field (ref null $node)) (field (ref null $item)))))
  (func (export "f") (param (ref null $node))))
