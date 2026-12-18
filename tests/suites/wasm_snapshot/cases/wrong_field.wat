(module
  (type $item (array i32))
  (rec
    (type $node
      (struct
        (field (ref null $node)) (field (mut (ref null $item))))))
  (import "m" "f" (func (param (ref null $node)))))
