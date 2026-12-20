use crate::generator::data::{PROJECT, exec};
use crate::generator::{Cell, array, object, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [3, 7, 14, 23, 38, 62, 100]
        .map(|columns| {
            let mut rows = Vec::new();
            for j in 0..24 {
                let mut fields = vec![("id".to_owned(), value(j))];
                for i in 0..columns {
                    fields.push((format!("c{i}"), value((13 * j + 7 * i) % 77)));
                }
                rows.push(object(fields));
            }
            let rules: Vec<_> = (0..columns)
                .map(|i| format!(r#"  {{key:"c{i}",min:{},max:{}}},"#, 2 + i % 4, 69 + i % 5))
                .collect();
            let call = exec("cat build/checks.json")
                .workdir(PROJECT)
                .max_output_tokens(28_000)
                .reply(array(rows).as_str(), 120 * columns + 98);
            Cell::new(format!("{family}-{columns}"), [call]).var("rules", rules.join("\n"))
        })
        .into()
}
