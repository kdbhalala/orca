//! Read-only Markdown view: give it text and a base folder.

mod parse;
mod render;
mod target;
#[cfg(test)]
mod tests;
mod view;

use parse::settled;
pub use parse::{Block, Callout, Image, Kind, Style, parse};
pub use target::{Target, target};
pub use view::{MarkdownView, Open};

use std::{io::Read, path::Path};

/// What a document may read. Local files by default; hosts override both.
pub trait Resources: Send + Sync {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        // Refuses devices and pipes, which never end.
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Not a file".into());
        }
        let mut bytes = Vec::new();
        file.take(crate::picture::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    }
    /// A remote `http(s)` image.
    fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
        Err("Remote images are not available here".into())
    }
}
