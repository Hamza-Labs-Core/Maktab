//! The review file beside a document: `<file name>.maktab-review.json`.
//!
//! It holds the comments, suggestions and history of a local document, with what undo needs.
use crate::engines::{locked, Reply};
use crate::workspace::read_file;
use maktab_protocol::agents::{AgentError, AgentErrorCode, ReviewState};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const ENDING: &str = ".maktab-review.json";
const FORMAT: u32 = 1;
const MAX_REVIEW_BYTES: usize = 128 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewFile {
    format: u32,
    review: ReviewState,
}

#[derive(Serialize)]
struct ReviewFileRef<'a> {
    format: u32,
    review: &'a ReviewState,
}

/// Where the review file of a document is.
pub fn path_of(document: &Path) -> PathBuf {
    let mut name = document.as_os_str().to_owned();
    name.push(ENDING);
    name.into()
}

/// The record of a document. A document without a review file has an empty one.
pub fn load(document: &Path) -> Reply<ReviewState> {
    let path = path_of(document);
    if path.symlink_metadata().is_err() {
        return Ok(ReviewState::default());
    }
    // A damaged record is never replaced, because it may hold people's comments.
    let bytes = read_file(&path, MAX_REVIEW_BYTES)?;
    match serde_json::from_slice::<ReviewFile>(&bytes) {
        Ok(file) if file.format == FORMAT => Ok(file.review),
        _ => Err(locked("the review file beside this document can't be read")),
    }
}

pub(crate) fn encode(review: &ReviewState) -> Reply<Vec<u8>> {
    let file = ReviewFileRef {
        format: FORMAT,
        review,
    };
    let bytes = serde_json::to_vec(&file).map_err(|_| AgentErrorCode::Internal)?;
    if bytes.len() > MAX_REVIEW_BYTES {
        return Err(AgentError::hinted(
            AgentErrorCode::TooLarge,
            "the review file of this document is full",
        ));
    }
    Ok(bytes)
}
