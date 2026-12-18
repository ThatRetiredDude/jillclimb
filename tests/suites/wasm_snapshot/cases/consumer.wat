(module
  (type (func))
  (type $item (array i32))
  (rec
    (type $node
      (struct
        (field (ref null $node)) (field (ref null $item)))))
  (import "m" "f" (func (param (ref null $node)))))
