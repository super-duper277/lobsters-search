use wasm_bindgen::prelude::*;

use crate::{Index, Source};

#[wasm_bindgen]
pub struct Engine(Index);

#[wasm_bindgen]
impl Engine {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: &[u8]) -> Result<Engine, JsError> {
        Index::load(bytes).map(Engine).map_err(JsError::new)
    }

    #[wasm_bindgen(getter)]
    pub fn count(&self) -> usize {
        self.0.discussions.len()
    }

    pub fn search(
        &self,
        query: &str,
        now_seconds: f64,
        newest: bool,
        limit: usize,
        source: Option<String>,
    ) -> Result<String, JsError> {
        let filter = match source.as_deref() {
            Some("lobsters") => Some(Source::Lobsters),
            Some("hacker_news") => Some(Source::HackerNews),
            _ => None,
        };
        let results = self
            .0
            .search_filtered(query, now_seconds as i64, newest, limit, filter);
        Ok(serde_json::to_string(&results)?)
    }
}
