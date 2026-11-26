//! Column names learned from `CREATE TABLE` statements, needed for positional
//! `INSERT INTO t VALUES (...)` (mysqldump and sqlite `.dump` write those).

use std::collections::HashMap;

#[derive(Default)]
pub struct Schema {
    by_full: HashMap<String, Vec<(String, String)>>,
    by_bare: HashMap<String, Vec<(String, String)>>,
}

pub fn display_name(parts: &[String]) -> String {
    parts.join(".")
}

impl Schema {
    pub fn add(&mut self, parts: &[String], cols: Vec<(String, String)>) {
        let full = parts.join(".").to_ascii_lowercase();
        if let Some(bare) = parts.last() {
            self.by_bare.insert(bare.to_ascii_lowercase(), cols.clone());
        }
        self.by_full.insert(full, cols);
    }

    pub fn columns(&self, parts: &[String]) -> Option<&Vec<(String, String)>> {
        let full = parts.join(".").to_ascii_lowercase();
        self.by_full.get(&full).or_else(|| parts.last().and_then(|b| self.by_bare.get(&b.to_ascii_lowercase())))
    }

    pub fn names(&self, parts: &[String]) -> Option<Vec<String>> {
        self.columns(parts).map(|c| c.iter().map(|x| x.0.clone()).collect())
    }

    pub fn col_type(&self, parts: &[String], col: &str) -> String {
        self.columns(parts)
            .and_then(|cs| cs.iter().find(|c| c.0.eq_ignore_ascii_case(col)).map(|c| c.1.clone()))
            .unwrap_or_default()
    }
}
