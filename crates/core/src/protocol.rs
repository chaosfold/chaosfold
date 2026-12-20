//! Centralized wire, HTTP, MIME, cryptographic, and storage protocol constants.
//! All constants in this module are permanently brand-neutral.

/// Brand-neutral UDS/HTTP request headers shared by CLI, daemon, and Web UI.
pub const HEADER_CWD: &str = "X-Kernel-Cwd";
pub const HEADER_SPACE: &str = "X-Kernel-Space";
pub const HEADER_SCOPE: &str = "X-Kernel-Scope";
pub const HEADER_CLIENT: &str = "X-Kernel-Client";
pub const HEADER_SESSION_ID: &str = "X-Session-Id";
pub const CLI_CLIENT_ID: &str = "kernel-cli";

/// Brand-neutral preview MIME types for DataFusion tables and opaque binaries.
pub const MIME_TABLE_PREVIEW: &str = "application/vnd.kernel.table+json";
pub const MIME_BINARY_PREVIEW: &str = "application/vnd.kernel.binary+json";

/// Synthetic primary-key column emitted by Dynamic View scaffolding when a table has no natural PK.
pub const VIEW_SYNTHETIC_ROW_ID: &str = "_row_id";

/// Encrypted segment/blob magic header.
pub const ENC_MAGIC: &[u8; 8] = b"KENC01\0\0";

/// Passphrase KDF context & domain prefix.
pub const KDF_CONTEXT: &str = "Kernel Sync Passphrase KDF v1";
pub const KDF_DOMAIN_PREFIX: &[u8] = b"kernel-kdf-v1:";

/// Config bundle checksum domain prefix.
pub const BUNDLE_CHECKSUM_PREFIX: &[u8] = b"kernel-bundle-v1\0";

/// Machine hardware fingerprint salt.
pub const HW_FINGERPRINT_SALT: &[u8] = b"kernel-hw-salt-v1:";

/// Portable Markdown Vault manifest, markers, and frontmatter field names.
pub const VAULT_MANIFEST_FILENAME: &str = ".vault-export-manifest.json";
pub const VAULT_LINKS_BEGIN: &str = "<!-- kernel:links:begin -->";
pub const VAULT_LINKS_END: &str = "<!-- kernel:links:end -->";
pub const VAULT_KEY_FIELD: &str = "memory_key";
pub const VAULT_ID_FIELD: &str = "memory_id";
pub const VAULT_SPACE_FIELD: &str = "memory_space";
pub const VAULT_URI_FIELD: &str = "asset_uri";

/// Materialized Control Plane skill bundle manifest filename.
pub const SKILL_BUNDLE_MANIFEST_FILE: &str = ".skill-bundle.json";

/// HttpOnly browser/iPad Workbench authentication cookie name.
pub const AUTH_COOKIE_NAME: &str = "wb_auth";
