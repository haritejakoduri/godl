//! What the daemon answers the page with, without a type for every one of
//! its answers.

use serde_json::Value;

pub trait Get {
    /// Empty if there's none.
    fn text(&self, name: &str) -> String;
    fn int(&self, name: &str) -> i64;
    fn number(&self, name: &str) -> f64;
    fn is(&self, name: &str) -> bool;
    fn all(&self, name: &str) -> &[Value];
}

impl Get for Value {
    fn text(&self, name: &str) -> String {
        self[name].as_str().unwrap_or_default().into()
    }

    fn int(&self, name: &str) -> i64 {
        self[name].as_i64().unwrap_or(0)
    }

    fn number(&self, name: &str) -> f64 {
        self[name].as_f64().unwrap_or(0.0)
    }

    fn is(&self, name: &str) -> bool {
        self[name] == true
    }

    fn all(&self, name: &str) -> &[Value] {
        self[name].as_array().map_or(&[], |a| a)
    }
}
