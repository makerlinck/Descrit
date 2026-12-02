//! 凭据的存储：数据目录中的加密文件 `secrets.bin`。
//!
//! - 文件格式：1 字节版本（1）+ 12 字节随机 nonce + ChaCha20-Poly1305 加密的 JSON（带 16 字节认证标签）。每次写入
//!   换新的 nonce，先写临时文件再改名（权限 0600，只在 Unix 上设置；Windows 上沿用数据目录的访问控制）；
//! - 密钥（32 字节）的来源依次为：环境变量 `DESCRIT_SECRET_KEY`（base64）、配置的 `secret_key_file`（文件内容为
//!   base64）、数据目录中的 `secret.key`（不存在时生成，调用方记一条警告）。文件存在而无法解密（密钥不对或文件
//!   损坏）时打开失败，服务拒绝启动，不覆盖原文件；
//! - 明文只在内存中、只经 [`descrit_app::Secret`] 传递，不进日志、错误信息与 Debug 输出。

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use descrit_app::{CredentialMeta, Secret, Secrets, SecretsError};
use descrit_domain::Timestamp;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

/// 数据目录中的凭据文件。
pub const SECRETS_FILE: &str = "secrets.bin";
/// 没有配置密钥时生成在数据目录中的密钥文件。
pub const SECRET_KEY_FILE: &str = "secret.key";
/// 提供密钥（base64 编码的 32 字节）的环境变量。
pub const SECRET_KEY_ENV: &str = "DESCRIT_SECRET_KEY";

const FORMAT_VERSION: u8 = 1;
const KEY_LEN: usize = 32;
/// 附加认证数据：把密文绑定到这种文件与格式版本。
const AAD: &[u8] = b"descrit-secrets-v1";

/// 打开凭据存储的失败。信息中不含密钥与明文。
#[derive(Debug, thiserror::Error)]
pub enum SecretsOpenError {
    #[error("{source_name} is not a valid key: {reason}")]
    InvalidKey {
        source_name: String,
        reason: &'static str,
    },
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "cannot decrypt {path}: the key does not match or the file is damaged (the file is left unchanged)"
    )]
    Decrypt { path: PathBuf },
    #[error("system random number generator failed")]
    Random,
    #[error(
        "{path} exists but there is no key for it: set DESCRIT_SECRET_KEY or secret_key_file, or restore {key_file}"
    )]
    MissingKey { path: PathBuf, key_file: PathBuf },
}

/// 凭据文件的密钥。Debug 不输出内容。
#[derive(Clone)]
pub struct SecretKey([u8; KEY_LEN]);

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(***)")
    }
}

/// 密钥从哪里来。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// 环境变量 `DESCRIT_SECRET_KEY`
    Env,
    /// 配置的 `secret_key_file`
    File(PathBuf),
    /// 数据目录中的 `secret.key`；`created` 为本次生成
    DataDir { path: PathBuf, created: bool },
}

impl KeySource {
    /// 密钥文件的权限宽于 0600（组或其他用户有任何权限）时返回文件与它的权限位（Unix）。生成的文件
    /// 与环境变量不检查；Windows 不检查（文件继承所在目录的权限）。
    pub fn loose_permissions(&self) -> Option<(PathBuf, u32)> {
        let path = match self {
            KeySource::File(path)
            | KeySource::DataDir {
                path,
                created: false,
            } => path,
            _ => return None,
        };
        loose_mode(path).map(|mode| (path.clone(), mode))
    }
}

#[cfg(unix)]
fn loose_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).ok()?.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then_some(mode)
}

#[cfg(not(unix))]
fn loose_mode(_path: &Path) -> Option<u32> {
    None
}

impl SecretKey {
    /// base64（标准字母表，可以没有填充）编码的 32 字节；`source_name` 只用于错误信息。
    pub fn from_base64(text: &str, source_name: &str) -> Result<Self, SecretsOpenError> {
        let invalid = |reason| SecretsOpenError::InvalidKey {
            source_name: source_name.to_string(),
            reason,
        };
        let text = text.trim();
        let bytes = STANDARD
            .decode(text)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
            .map_err(|_| invalid("it must be base64"))?;
        let key: [u8; KEY_LEN] = bytes
            .try_into()
            .map_err(|_| invalid("it must decode to 32 bytes"))?;
        Ok(Self(key))
    }

    /// 生成随机的密钥。
    pub fn generate() -> Result<Self, SecretsOpenError> {
        let mut key = [0u8; KEY_LEN];
        SystemRandom::new()
            .fill(&mut key)
            .map_err(|_| SecretsOpenError::Random)?;
        Ok(Self(key))
    }

    pub fn to_base64(&self) -> String {
        STANDARD.encode(self.0)
    }

    /// 按顺序取密钥：`env`（环境变量的值）、`key_file`（配置的密钥文件，必须存在）、`<data>/secret.key`
    /// （不存在时生成，权限 0600）。
    pub fn resolve(
        env: Option<&str>,
        key_file: Option<&Path>,
        data_dir: &Path,
    ) -> Result<(Self, KeySource), SecretsOpenError> {
        if let Some(v) = env.filter(|v| !v.trim().is_empty()) {
            return Ok((Self::from_base64(v, SECRET_KEY_ENV)?, KeySource::Env));
        }
        if let Some(path) = key_file {
            let text = std::fs::read_to_string(path).map_err(|source| SecretsOpenError::Read {
                path: path.to_path_buf(),
                source,
            })?;
            let key = Self::from_base64(&text, &path.display().to_string())?;
            return Ok((key, KeySource::File(path.to_path_buf())));
        }
        let path = data_dir.join(SECRET_KEY_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let key = Self::from_base64(&text, &path.display().to_string())?;
                Ok((
                    key,
                    KeySource::DataDir {
                        path,
                        created: false,
                    },
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                let mut text = key.to_base64();
                text.push('\n');
                write_private(&path, text.as_bytes(), true)?;
                Ok((
                    key,
                    KeySource::DataDir {
                        path,
                        created: true,
                    },
                ))
            }
            Err(source) => Err(SecretsOpenError::Read { path, source }),
        }
    }
}

/// 打开数据目录中的凭据文件，密钥按 [`SecretKey::resolve`] 的顺序取得。没有配置密钥、`secret.key` 不存在而
/// `secrets.bin` 已存在时失败（不生成新的密钥：它无法解密已有的文件）。
pub fn open_data_dir_secrets(
    env: Option<&str>,
    key_file: Option<&Path>,
    data_dir: &Path,
) -> Result<(FileSecrets, KeySource), SecretsOpenError> {
    let path = data_dir.join(SECRETS_FILE);
    let generated = data_dir.join(SECRET_KEY_FILE);
    let configured = env.is_some_and(|v| !v.trim().is_empty()) || key_file.is_some();
    if !configured && !generated.exists() && path.exists() {
        return Err(SecretsOpenError::MissingKey {
            path,
            key_file: generated,
        });
    }
    let (key, source) = SecretKey::resolve(env, key_file, data_dir)?;
    Ok((FileSecrets::open(path, &key)?, source))
}

/// 只有所有者能读写的文件：先写 `<path>.tmp` 再改名（`create_new` 时目标已存在则失败）。
fn write_private(path: &Path, bytes: &[u8], create_new: bool) -> Result<(), SecretsOpenError> {
    let write_err = |source| SecretsOpenError::Write {
        path: path.to_path_buf(),
        source,
    };
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp).map_err(write_err)?;
    #[cfg(unix)]
    {
        // 临时文件可能是之前留下的（mode 只在创建时生效）
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(write_err)?;
    }
    file.write_all(bytes).map_err(write_err)?;
    file.sync_all().map_err(write_err)?;
    drop(file);
    if create_new && path.exists() {
        let _ = std::fs::remove_file(&tmp);
        return Err(write_err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "the file already exists",
        )));
    }
    std::fs::rename(&tmp, path).map_err(write_err)?;
    #[cfg(unix)]
    {
        // 改名记在目录项中：同步目录，断电后不会回到改名之前
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(write_err)?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEntry {
    secret: String,
    updated_at: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StoredFile {
    credentials: BTreeMap<String, StoredEntry>,
}

#[derive(Clone)]
struct Entry {
    secret: Secret,
    updated_at: Timestamp,
}

/// 加密文件中的凭据。全部凭据在内存中，每次修改整体重写文件。
pub struct FileSecrets {
    path: PathBuf,
    key: LessSafeKey,
    rng: SystemRandom,
    entries: Mutex<BTreeMap<String, Entry>>,
}

impl fmt::Debug for FileSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSecrets")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl FileSecrets {
    /// 打开 `path`（不存在时为空，第一次写入时创建）。无法解密时失败，不修改文件。
    pub fn open(path: PathBuf, key: &SecretKey) -> Result<Self, SecretsOpenError> {
        let key = LessSafeKey::new(
            UnboundKey::new(&CHACHA20_POLY1305, &key.0).expect("32-byte ChaCha20-Poly1305 key"),
        );
        let entries = match std::fs::read(&path) {
            Ok(bytes) => decrypt(&key, &bytes)
                .ok_or_else(|| SecretsOpenError::Decrypt { path: path.clone() })?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => return Err(SecretsOpenError::Read { path, source }),
        };
        Ok(Self {
            path,
            key,
            rng: SystemRandom::new(),
            entries: Mutex::new(entries),
        })
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 加密并写入；成功后才替换内存中的内容。
    fn persist(
        &self,
        entries: &mut MutexGuard<'_, BTreeMap<String, Entry>>,
        next: BTreeMap<String, Entry>,
    ) -> Result<(), SecretsError> {
        let stored = StoredFile {
            credentials: next
                .iter()
                .map(|(name, e)| {
                    (
                        name.clone(),
                        StoredEntry {
                            secret: e.secret.expose().to_string(),
                            updated_at: e.updated_at.to_rfc3339(),
                        },
                    )
                })
                .collect(),
        };
        let mut buf = serde_json::to_vec(&stored).expect("credentials serialize");
        let mut nonce = [0u8; NONCE_LEN];
        self.rng
            .fill(&mut nonce)
            .map_err(|_| SecretsError("system random number generator failed".into()))?;
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(AAD),
                &mut buf,
            )
            .map_err(|_| SecretsError("encryption failed".into()))?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + buf.len());
        out.push(FORMAT_VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&buf);
        write_private(&self.path, &out, false).map_err(|e| SecretsError(e.to_string()))?;
        **entries = next;
        Ok(())
    }
}

fn decrypt(key: &LessSafeKey, bytes: &[u8]) -> Option<BTreeMap<String, Entry>> {
    let (&version, rest) = bytes.split_first()?;
    if version != FORMAT_VERSION || rest.len() < NONCE_LEN {
        return None;
    }
    let (nonce, sealed) = rest.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buf = sealed.to_vec();
    let plain = key.open_in_place(nonce, Aad::from(AAD), &mut buf).ok()?;
    let stored: StoredFile = serde_json::from_slice(plain).ok()?;
    stored
        .credentials
        .into_iter()
        .map(|(name, e)| {
            Some((
                name,
                Entry {
                    secret: Secret::new(e.secret),
                    updated_at: Timestamp::parse(&e.updated_at).ok()?,
                },
            ))
        })
        .collect()
}

impl Secrets for FileSecrets {
    fn list(&self) -> Result<Vec<CredentialMeta>, SecretsError> {
        Ok(self
            .lock()
            .iter()
            .map(|(name, e)| CredentialMeta {
                name: name.clone(),
                updated_at: e.updated_at,
            })
            .collect())
    }

    fn get(&self, name: &str) -> Result<Option<Secret>, SecretsError> {
        Ok(self.lock().get(name).map(|e| e.secret.clone()))
    }

    fn put(&self, name: &str, secret: &Secret, now: Timestamp) -> Result<bool, SecretsError> {
        let mut entries = self.lock();
        let mut next = entries.clone();
        let created = next
            .insert(
                name.to_string(),
                Entry {
                    secret: secret.clone(),
                    updated_at: now,
                },
            )
            .is_none();
        self.persist(&mut entries, next)?;
        Ok(created)
    }

    fn delete(&self, name: &str) -> Result<bool, SecretsError> {
        let mut entries = self.lock();
        if !entries.contains_key(name) {
            return Ok(false);
        }
        let mut next = entries.clone();
        next.remove(name);
        self.persist(&mut entries, next)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(1_795_581_060_000 + ms)
    }

    const PLAIN: &str = "sk-test-PLAINTEXT-4f1c9a";

    #[test]
    fn round_trip_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE);
        let key = SecretKey::generate().unwrap();
        let s = FileSecrets::open(path.clone(), &key).unwrap();
        assert!(s.list().unwrap().is_empty());
        assert!(!path.exists(), "没有写入前不创建文件");
        assert!(s.put("openai", &Secret::new(PLAIN), t(0)).unwrap());
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(raw[0], FORMAT_VERSION);
        let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
        assert!(!contains(&raw, PLAIN.as_bytes()), "明文不出现在文件中");
        assert!(!contains(&raw, b"openai"), "名称也加密");
        assert!(!s.put("openai", &Secret::new("v2"), t(5)).unwrap());
        assert!(s.put("anthropic", &Secret::new("a"), t(7)).unwrap());

        let s = FileSecrets::open(path.clone(), &key).unwrap();
        assert_eq!(
            s.list().unwrap(),
            vec![
                CredentialMeta {
                    name: "anthropic".into(),
                    updated_at: t(7)
                },
                CredentialMeta {
                    name: "openai".into(),
                    updated_at: t(5)
                },
            ]
        );
        assert_eq!(s.get("openai").unwrap().unwrap().expose(), "v2");
        assert!(s.delete("openai").unwrap());
        assert!(!s.delete("openai").unwrap());
        let s = FileSecrets::open(path, &key).unwrap();
        assert_eq!(s.get("openai").unwrap(), None);
        assert_eq!(s.list().unwrap().len(), 1);
    }

    /// 每次写入换新的 nonce：同样的内容写两次，密文不同。
    #[test]
    fn nonce_changes_per_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE);
        let key = SecretKey::generate().unwrap();
        let s = FileSecrets::open(path.clone(), &key).unwrap();
        s.put("a", &Secret::new(PLAIN), t(0)).unwrap();
        let first = std::fs::read(&path).unwrap();
        s.put("a", &Secret::new(PLAIN), t(0)).unwrap();
        let second = std::fs::read(&path).unwrap();
        assert_ne!(first[1..1 + NONCE_LEN], second[1..1 + NONCE_LEN]);
        assert_ne!(first, second);
    }

    /// 密钥不对或文件损坏时打开失败，文件不变；错误信息不含明文与密钥。
    #[test]
    fn wrong_key_or_damage_refuses_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE);
        let key = SecretKey::generate().unwrap();
        FileSecrets::open(path.clone(), &key)
            .unwrap()
            .put("a", &Secret::new(PLAIN), t(0))
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let other = SecretKey::generate().unwrap();
        let e = FileSecrets::open(path.clone(), &other).unwrap_err();
        assert!(matches!(e, SecretsOpenError::Decrypt { .. }));
        let text = format!("{e} {e:?}");
        assert!(!text.contains(PLAIN));
        assert!(!text.contains(&key.to_base64()));
        assert!(!text.contains(&other.to_base64()));
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let mut damaged = before.clone();
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        std::fs::write(&path, &damaged).unwrap();
        assert!(matches!(
            FileSecrets::open(path.clone(), &key),
            Err(SecretsOpenError::Decrypt { .. })
        ));
        std::fs::write(&path, [9u8, 1, 2]).unwrap();
        assert!(matches!(
            FileSecrets::open(path, &key),
            Err(SecretsOpenError::Decrypt { .. })
        ));
    }

    #[test]
    fn key_resolution_order() {
        let dir = tempfile::tempdir().unwrap();
        let env_key = SecretKey::generate().unwrap();
        let (k, src) = SecretKey::resolve(Some(&env_key.to_base64()), None, dir.path()).unwrap();
        assert_eq!((k.0, src), (env_key.0, KeySource::Env));
        assert!(!dir.path().join(SECRET_KEY_FILE).exists());

        let file_key = SecretKey::generate().unwrap();
        let key_file = dir.path().join("configured.key");
        std::fs::write(&key_file, format!("  {}\n", file_key.to_base64())).unwrap();
        let (k, src) = SecretKey::resolve(Some("  "), Some(&key_file), dir.path()).unwrap();
        assert_eq!((k.0, src), (file_key.0, KeySource::File(key_file.clone())));

        // 配置的文件不存在时失败（不生成）
        let missing = dir.path().join("missing.key");
        assert!(matches!(
            SecretKey::resolve(None, Some(&missing), dir.path()),
            Err(SecretsOpenError::Read { .. })
        ));
        assert!(!missing.exists());

        let (k1, src) = SecretKey::resolve(None, None, dir.path()).unwrap();
        let generated = dir.path().join(SECRET_KEY_FILE);
        assert_eq!(
            src,
            KeySource::DataDir {
                path: generated.clone(),
                created: true
            }
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&generated).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (k2, src) = SecretKey::resolve(None, None, dir.path()).unwrap();
        assert_eq!(k1.0, k2.0);
        assert!(matches!(src, KeySource::DataDir { created: false, .. }));

        let short = STANDARD.encode([1u8; 16]);
        for bad in ["not base64!", short.as_str()] {
            let e = SecretKey::resolve(Some(bad), None, dir.path()).unwrap_err();
            assert!(matches!(e, SecretsOpenError::InvalidKey { .. }), "{bad}");
            assert!(!e.to_string().contains(bad));
        }
        assert_eq!(format!("{k1:?}"), "SecretKey(***)");
    }

    /// 已有凭据文件而密钥文件丢失时不生成新的密钥。
    #[test]
    fn missing_key_for_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let (s, src) = open_data_dir_secrets(None, None, dir.path()).unwrap();
        assert!(matches!(src, KeySource::DataDir { created: true, .. }));
        s.put("a", &Secret::new(PLAIN), t(0)).unwrap();
        drop(s);
        let (s, _) = open_data_dir_secrets(None, None, dir.path()).unwrap();
        assert_eq!(s.get("a").unwrap().unwrap().expose(), PLAIN);
        drop(s);
        std::fs::remove_file(dir.path().join(SECRET_KEY_FILE)).unwrap();
        assert!(matches!(
            open_data_dir_secrets(None, None, dir.path()),
            Err(SecretsOpenError::MissingKey { .. })
        ));
        assert!(!dir.path().join(SECRET_KEY_FILE).exists());
        // 配置了别的密钥：无法解密，拒绝启动
        let other = SecretKey::generate().unwrap().to_base64();
        assert!(matches!(
            open_data_dir_secrets(Some(&other), None, dir.path()),
            Err(SecretsOpenError::Decrypt { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn secrets_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE);
        let s = FileSecrets::open(path.clone(), &SecretKey::generate().unwrap()).unwrap();
        s.put("a", &Secret::new(PLAIN), t(0)).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn loose_key_file_permissions_are_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let chmod = |p: &Path, mode| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        // 生成的 secret.key 为 0600
        let (_, src) = SecretKey::resolve(None, None, dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), None);
        let generated = dir.path().join(SECRET_KEY_FILE);
        let (_, src) = SecretKey::resolve(None, None, dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), None);
        chmod(&generated, 0o640);
        let (_, src) = SecretKey::resolve(None, None, dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), Some((generated.clone(), 0o640)));

        let file = dir.path().join("configured.key");
        std::fs::write(&file, SecretKey::generate().unwrap().to_base64()).unwrap();
        chmod(&file, 0o644);
        let (_, src) = SecretKey::resolve(None, Some(&file), dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), Some((file.clone(), 0o644)));
        chmod(&file, 0o400);
        let (_, src) = SecretKey::resolve(None, Some(&file), dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), None);
        let env = SecretKey::generate().unwrap().to_base64();
        let (_, src) = SecretKey::resolve(Some(&env), Some(&file), dir.path()).unwrap();
        assert_eq!(src.loose_permissions(), None);
    }

    /// 写入失败（目录不存在）时内存中的内容不变，错误信息不含明文。
    #[test]
    fn failed_write_keeps_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing-dir").join(SECRETS_FILE);
        let s = FileSecrets::open(path, &SecretKey::generate().unwrap()).unwrap();
        let e = s.put("a", &Secret::new(PLAIN), t(0)).unwrap_err();
        assert!(!format!("{e} {e:?}").contains(PLAIN));
        assert_eq!(s.get("a").unwrap(), None);
        assert!(!format!("{s:?}").contains(PLAIN));
    }
}
