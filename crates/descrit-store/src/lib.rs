//! 存储适配器：SQLite 仓储与 schema、CAS、上传暂存区、本地文件、缩略图。

mod annotation;
mod batch;
mod calls;
mod checkpoint;
mod dataset;
mod entity;
mod fs;
mod issue;
mod media;
mod prompts;
mod reference;
mod remote;
mod schema;
mod secrets;
mod sqlite;

pub use fs::{FsCas, FsFiles, FsStaging, canonicalize};
pub use media::ImageThumbnailer;
pub use schema::{DB_FILE, LOCK_FILE, OpenError, SCHEMA_VERSION};
pub use secrets::{
    FileSecrets, KeySource, SECRET_KEY_ENV, SECRET_KEY_FILE, SECRETS_FILE, SecretKey,
    SecretsOpenError, open_data_dir_secrets,
};
pub use sqlite::SqliteStore;
