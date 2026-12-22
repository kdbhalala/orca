//! App settings: the schema, the stored values, the writer, and the page that edits them.

mod apply;
pub mod model;
mod page;
pub mod schema;
pub mod sync;

pub use apply::Settings;
