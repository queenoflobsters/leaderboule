//! Contrat de pagination partagé entre le client et le serveur.

use serde::{Deserialize, Serialize};

/// Page de résultats accompagnée de ses métadonnées de pagination.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub page: u64,
    pub total: u64,
}

impl<T> Page<T> {
    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub fn new(items: Vec<T>, page: u64, total: u64) -> Self {
        Self { items, page, total }
    }
}

#[cfg(test)]
mod tests {
    use super::Page;

    #[test]
    fn page_serializes_and_deserializes_metadata() {
        let page = Page::new(vec!["a".to_string(), "b".to_string()], 2, 7);
        let encoded = serde_json::to_value(&page).expect("sérialisation Page");
        assert_eq!(encoded["page"], 2);
        assert_eq!(encoded["total"], 7);
        assert_eq!(encoded["items"].as_array().map(Vec::len), Some(2));

        let decoded: Page<String> = serde_json::from_value(encoded).expect("désérialisation Page");
        assert_eq!(decoded, page);
    }
}
