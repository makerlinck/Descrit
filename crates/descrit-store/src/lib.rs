//! 存储适配器：SQLite 仓储与 schema、CAS、上传暂存区、本地文件、缩略图。

mod annotation;
mod batch;
mod checkpoint;
mod dataset;
mod entity;
mod fs;
mod issue;
mod media;
mod reference;
mod schema;
mod sqlite;

pub use fs::{FsCas, FsFiles, FsStaging, canonicalize};
pub use media::ImageThumbnailer;
pub use schema::{DB_FILE, LOCK_FILE, OpenError, SCHEMA_VERSION};
pub use sqlite::SqliteStore;
