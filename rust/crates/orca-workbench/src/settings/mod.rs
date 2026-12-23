//! App settings: the schema, the stored values, the writer, and the page that edits them.

mod apply;
mod hooks;
pub mod model;
mod page;
mod projects;
pub mod schema;
mod state;
pub mod sync;

pub use apply::Settings;
