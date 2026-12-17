//! Coordinator-host credential custody for managed DingTalk.
//! SQLite stores DPAPI ciphertext in the configuration transaction. Files are import-only.

use std::{
    fs,
    io::Read,
    path::Path,
};

use ring::rand::{SecureRandom, SystemRandom};

use super::Error;

const UNAVAILABLE: Error = Error::Conflict("host credential storage is unavailable");
const MAX_BLOB: usize = 16384;
const PREFIX: &str = "dpapi-v1:";

use rusqlite::{Connection, OptionalExtension, params};

pub(super) const SCHEMA: &str = "CREATE TABLE dingtalk_sealed_credentials(
 reference TEXT PRIMARY KEY NOT NULL, ciphertext BLOB NOT NULL CHECK(typeof(ciphertext)='blob' AND length(ciphertext) BETWEEN 1 AND 16384)
) WITHOUT ROWID;";

pub(super) struct Vault<'a> {
    db: &'a Connection,
}

pub(super) fn import_referenced(db: &Connection) -> Result<(), Error> {
    let Some(root) = std::env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR") else {
        return Ok(());
    };
    import_from(db, Path::new(&root))
}

fn import_from(db: &Connection, root: &Path) -> Result<(), Error> {
    if !root.is_absolute() || !usable_entry(root).is_ok_and(|e| e.is_dir()) {
        return Ok(());
    }
    let mut q = db.prepare(
        "SELECT credential_ref FROM dingtalk_workspace_credentials
       UNION SELECT credential_ref FROM dingtalk_integration_configs
       EXCEPT SELECT reference FROM dingtalk_sealed_credentials",
    )?;
    let refs = q
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for reference in refs {
        let Some(id) = reference
            .strip_prefix(PREFIX)
            .filter(|v| v.len() == 32 && v.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')))
        else {
            continue;
        };
        let path = root.join(format!("{id}.bin"));
        if !usable_entry(&path).is_ok_and(|e| e.is_file() && e.len() <= MAX_BLOB as u64) {
            continue;
        }
        let mut data = Vec::new();
        if fs::File::open(path)
            .and_then(|f| f.take((MAX_BLOB + 1) as u64).read_to_end(&mut data))
            .is_err()
            || data.is_empty()
            || data.len() > MAX_BLOB
        {
            continue;
        }
        let Ok(bytes) = host_protect(&data, true) else {
            continue;
        };
        let secret = HostSecret(bytes);
        if let Ok(v) = secret.as_str() {
            if !v.trim().is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control) {
                Vault { db }.seal(&reference, v)?;
            }
        }
    }
    Ok(())
}

impl<'a> Vault<'a> {
    pub(super) fn configured(db: &'a Connection) -> Result<Option<Self>, Error> {
        if super::dingtalk_credentials::in_fixture_mode()
            && std::env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR").is_none()
        {
            return Ok(None);
        }
        Ok(cfg!(windows).then_some(Self { db }))
    }
    pub(super) fn available_for_input() -> bool {
        cfg!(windows)
            && (!super::dingtalk_credentials::in_fixture_mode()
                || std::env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR").is_some())
    }
    fn seal(&self, reference: &str, secret: &str) -> Result<(), Error> {
        let plain = HostSecret([reference.as_bytes(), b"\0", secret.as_bytes()].concat());
        let blob = host_protect(&plain.0, false)?;
        self.db.execute(
            "INSERT INTO dingtalk_sealed_credentials(reference,ciphertext) VALUES(?,?)",
            params![reference, blob],
        )?;
        Ok(())
    }
    /// A missing or empty field keeps the existing reference. Explicit text is sealed under a new
    /// reference first, so a configuration transaction failure cannot break the old credential.
    pub(super) fn for_save(
        &self,
        previous: Option<&str>,
        supplied: Option<&str>,
    ) -> Result<String, Error> {
        let Some(secret) = supplied.filter(|value| !value.is_empty()) else {
            let reference = previous.ok_or(Error::BadRequest("a first credential is required"))?;
            self.load(reference)?;
            return Ok(reference.into());
        };
        if secret.len() > 4096 || secret.chars().any(char::is_control) || secret.trim().is_empty() {
            return Err(Error::BadRequest("invalid credential"));
        }
        let mut nonce = [0_u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| UNAVAILABLE)?;
        let hex = nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let reference = format!("{PREFIX}{hex}");
        self.seal(&reference, secret)?;
        Ok(reference)
    }

    pub(super) fn load(&self, reference: &str) -> Result<HostSecret, Error> {
        let blob:Vec<u8>=self.db.query_row("SELECT ciphertext FROM dingtalk_sealed_credentials WHERE reference=? AND length(ciphertext) BETWEEN 1 AND 16384",[reference],|r|r.get(0)).optional()?.ok_or(UNAVAILABLE)?;
        let plain = HostSecret(host_protect(&blob, true)?);
        let value = plain
            .0
            .strip_prefix(reference.as_bytes())
            .and_then(|v| v.strip_prefix(&[0]))
            .filter(|v| !v.is_empty())
            .ok_or(UNAVAILABLE)?;
        Ok(HostSecret(value.to_vec()))
    }
}

pub(super) struct HostSecret(Vec<u8>);
impl HostSecret {
    pub(super) fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
    pub(super) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    pub(super) fn as_str(&self) -> Result<&str, Error> {
        std::str::from_utf8(&self.0).map_err(|_| UNAVAILABLE)
    }
}

impl Drop for HostSecret {
    fn drop(&mut self) {
        // A volatile write prevents the compiler from eliminating the clear on final use.
        for byte in &mut self.0 {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

fn usable_entry(path: &Path) -> std::io::Result<fs::Metadata> {
    let entry = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let reparse = {
        use std::os::windows::fs::MetadataExt;
        entry.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse = entry.is_symlink();
    if reparse {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    Ok(entry)
}

#[cfg(windows)]
pub(super) fn host_protect(input: &[u8], unseal: bool) -> Result<Vec<u8>, Error> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    let input_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // The provided input lives for the whole call. DPAPI allocates the result with LocalAlloc.
    let successful = unsafe {
        if unseal {
            CryptUnprotectData(
                &input_blob,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input_blob,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if successful == 0 || output.pbData.is_null() {
        return Err(UNAVAILABLE);
    }
    let copy = if output.cbData as usize <= MAX_BLOB {
        Some(unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) }.to_vec())
    } else {
        None
    };
    if unseal {
        for index in 0..output.cbData as usize {
            unsafe { std::ptr::write_volatile(output.pbData.add(index), 0) };
        }
    }
    unsafe { LocalFree(output.pbData.cast()) };
    copy.ok_or(UNAVAILABLE)
}

#[cfg(not(windows))]
fn host_protect(_input: &[u8], _unseal: bool) -> Result<Vec<u8>, Error> {
    Err(UNAVAILABLE)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn blind_replace_and_empty_preserve_use_actual_dpapi() -> Result<(), Error> {
        let root = tempfile::tempdir().expect("temporary credential directory");
        let db = Connection::open(root.path().join("vault.sqlite"))?;
        db.execute_batch(SCHEMA)?;
        let store = Vault { db: &db };
        let original = "fixture-credential-first";
        let next = "fixture-credential-second";
        assert!(store.for_save(None, None).is_err());
        let first = store.for_save(None, Some(original))?;
        let ciphertext: Vec<u8> = db.query_row(
            "SELECT ciphertext FROM dingtalk_sealed_credentials WHERE reference=?",
            [&first],
            |r| r.get(0),
        )?;
        assert!(
            !ciphertext
                .windows(original.len())
                .any(|window| window == original.as_bytes())
        );
        assert_eq!(store.load(&first)?.0, original.as_bytes());
        assert_eq!(store.for_save(Some(&first), None)?, first);
        assert_eq!(store.for_save(Some(&first), Some(""))?, first);
        let second = store.for_save(Some(&first), Some(next))?;
        assert_ne!(first, second);
        assert_eq!(store.load(&second)?.0, next.as_bytes());
        assert_eq!(store.load(&first)?.0, original.as_bytes());
        assert!(store.load("dpapi-v1:../other").is_err());
        assert!(store.for_save(Some(&second), Some(" ")).is_err());
        Ok(())
    }

    #[test]
    fn migrate_restart_rotate_and_reject_tampering() -> Result<(), Error> {
        let folder = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let path = folder.path().join("platform.db");
        let mut db = Connection::open(&path)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch("CREATE TABLE dingtalk_workspace_credentials(credential_ref TEXT); CREATE TABLE dingtalk_integration_configs(credential_ref TEXT);")?;
        let id = "1234567890abcdeffedcba0987654321";
        let legacy = format!("{PREFIX}{id}");
        db.execute(
            "INSERT INTO dingtalk_workspace_credentials VALUES(?)",
            [&legacy],
        )?;
        import_from(&db, tmp.path())?;
        assert!(Vault { db: &db }.load(&legacy).is_err());
        let fixture = "synthetic-only-legacy-test";
        fs::write(
            tmp.path().join(format!("{id}.bin")),
            host_protect(fixture.as_bytes(), false)?,
        )
        .unwrap();
        import_from(&db, tmp.path())?;
        import_from(&db, tmp.path())?;
        drop(tmp);
        let tx = db.transaction()?;
        let aborted = Vault { db: &tx }.for_save(None, Some("rejected-write"))?;
        tx.rollback()?;
        let new = Vault { db: &db }.for_save(None, Some("new-test-credential"))?;
        drop(db);
        let db = Connection::open(&path)?;
        let vault = Vault { db: &db };
        assert!(vault.load(&aborted).is_err());
        assert!(vault.load(&legacy)?.as_str()? == fixture);
        assert!(vault.load(&new)?.as_str()? == "new-test-credential");
        db.execute("UPDATE dingtalk_sealed_credentials SET ciphertext=(SELECT ciphertext FROM dingtalk_sealed_credentials WHERE reference=?) WHERE reference=?",params![new,legacy])?;
        assert!(vault.load(&legacy).is_err());
        Ok(())
    }
}
