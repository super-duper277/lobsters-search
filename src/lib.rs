//! The same on-disk search index and ranking code run natively and in WebAssembly.

#[cfg(not(target_arch = "wasm32"))]
pub mod build;
mod query;
mod text;
#[cfg(target_arch = "wasm32")]
mod wasm;

use fst::Map;
use serde::{Deserialize, Serialize};
use text::Address;

pub use query::{Hit, Results};

const MAGIC: &[u8] = b"LBST\x04";
const MAX_DECOMPRESSED: usize = 256 * 1024 * 1024;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Lobsters,
    HackerNews,
}

#[derive(Serialize, Deserialize)]
struct Discussion {
    source: Source,
    short_id: String,
    title: String,
    created_at: i64,
    address: Option<Address>,
    tags: Vec<String>,
    score: Option<i32>,
    comment_count: u32,
}

// The order also determines which occurrence to retain for a word in a thread.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Field {
    Comment(i64),
    Description,
    Url,
    Tag,
    Title,
    Date,
}

#[derive(Serialize, Deserialize)]
struct Posting {
    discussion: u32,
    field: Field,
}

#[derive(Serialize, Deserialize)]
struct StoredIndex {
    discussions: Vec<Discussion>,
    home: Vec<u32>,
    dictionary: Vec<u8>,
    lists: Vec<Vec<Posting>>,
}

pub struct Index {
    discussions: Vec<Discussion>,
    home: Vec<u32>,
    dictionary: Map<Vec<u8>>,
    lists: Vec<Vec<Posting>>,
}

impl Index {
    pub fn load(bytes: &[u8]) -> Result<Self, &'static str> {
        let compressed = bytes
            .strip_prefix(MAGIC)
            .ok_or("Unsupported index version. Rebuild the index and reload.")?;
        let raw =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(compressed, MAX_DECOMPRESSED)
                .map_err(|_| "The index is damaged or too large.")?;
        let StoredIndex {
            discussions,
            home,
            dictionary,
            lists,
        } = postcard::from_bytes(&raw).map_err(|_| "Invalid index data.")?;
        let dictionary = Map::new(dictionary).map_err(|_| "Invalid search dictionary.")?;
        if dictionary.len() != lists.len()
            || home.iter().any(|&i| i as usize >= discussions.len())
            || lists
                .iter()
                .flatten()
                .any(|p| p.discussion as usize >= discussions.len())
        {
            return Err("Invalid index references.");
        }
        Ok(Self {
            discussions,
            home,
            dictionary,
            lists,
        })
    }
}
