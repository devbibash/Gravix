use serde::Deserialize;
use std::collections::HashMap;

const EN_US_JSON: &str = include_str!("../../../i18n/en-US.json");

#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    #[allow(dead_code)]
    pub locale: String,
    pub dir: String,
    pub strings: HashMap<String, String>,
}

impl Catalog {
    pub fn default_en() -> Self {
        serde_json::from_str(EN_US_JSON).expect("embedded en-US.json must be valid JSON")
    }

    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.strings.get(key).map(|s| s.as_str()).unwrap_or(key)
    }

    pub fn is_rtl(&self) -> bool {
        self.dir.eq_ignore_ascii_case("rtl")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_english_catalog_loads_core_keys() {
        let cat = Catalog::default_en();
        assert_eq!(cat.locale, "en-US");
        assert!(!cat.is_rtl());
        assert_eq!(cat.t("app.title"), "Gravix Downloader");
        assert_eq!(cat.t("toolbar.add_link"), "Add link");
        assert_eq!(cat.t("progress.tab.per_network"), "Per-network");
    }
}
