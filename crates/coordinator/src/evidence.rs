use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use sha2::{Digest, Sha256};

use crate::model::{Error, Evidence};

pub(crate) const MAX_EVIDENCE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_UPLOAD_REQUEST_BYTES: usize = 6 * MAX_EVIDENCE_BYTES + 2048;

static STAGING_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn validate_content(content: &str, declared_digest: &str) -> Result<(), Error> {
    if content.is_empty() || content.len() > MAX_EVIDENCE_BYTES {
        return Err(Error::BadRequest(
            "evidence content is empty or exceeds 2 MiB",
        ));
    }
    if !valid_digest(declared_digest) || digest(content.as_bytes()) != declared_digest {
        return Err(Error::BadRequest(
            "evidence bytes do not match the declared digest",
        ));
    }
    serde_json::from_str::<serde_json::Value>(content)
        .map_err(|_| Error::BadRequest("evidence content must be valid JSON"))?;
    Ok(())
}

pub(crate) fn publish(
    root: &Path,
    attempt: i64,
    declared_digest: &str,
    bytes: &[u8],
) -> Result<(), Error> {
    fs::create_dir_all(root).map_err(storage_error)?;
    let directory = root.join(attempt.to_string());
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(storage_error(error)),
    }
    require_directory(&directory)?;
    let target = directory.join(reference(declared_digest));
    match fs::symlink_metadata(&target) {
        Ok(_) => return verify_file(&target, declared_digest, bytes.len()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(storage_error(error)),
    }

    let sequence = STAGING_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let staged = directory.join(format!(".upload-{}-{sequence}.part", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&staged)
        .map_err(storage_error)?;
    let staging = StagingFile(staged);
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    written.map_err(storage_error)?;
    match fs::hard_link(&staging.0, &target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            verify_file(&target, declared_digest, bytes.len())
        }
        Err(error) => Err(storage_error(error)),
    }
}

pub(crate) fn verify(root: &Path, attempt: i64, item: &Evidence, size: usize) -> Result<(), Error> {
    read(root, attempt, item, size).map(|_| ())
}

pub(crate) fn read(
    root: &Path,
    attempt: i64,
    item: &Evidence,
    size: usize,
) -> Result<Vec<u8>, Error> {
    if !valid_digest(&item.digest) || item.reference != reference(&item.digest) {
        return Err(Error::BadRequest(
            "evidence reference must use its canonical digest filename",
        ));
    }
    let directory = root.join(attempt.to_string());
    require_directory(&directory)?;
    read_file(&directory.join(&item.reference), &item.digest, size)
}

fn reference(digest: &str) -> String {
    format!("{digest}.json")
}

fn require_directory(directory: &Path) -> Result<(), Error> {
    if !fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()) {
        return Err(Error::Conflict("attempt evidence directory is unavailable"));
    }
    Ok(())
}

fn verify_file(path: &Path, expected_digest: &str, size: usize) -> Result<(), Error> {
    read_file(path, expected_digest, size).map(|_| ())
}

fn read_file(path: &Path, expected_digest: &str, size: usize) -> Result<Vec<u8>, Error> {
    if size == 0 || size > MAX_EVIDENCE_BYTES {
        return Err(Error::Conflict("invalid stored evidence size"));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| Error::Conflict("evidence file is missing from this attempt"))?;
    if !metadata.is_file() || metadata.len() != size as u64 {
        return Err(Error::Conflict(
            "evidence file size does not match its registration",
        ));
    }
    let mut contents = Vec::with_capacity(size);
    File::open(path)
        .and_then(|file| file.take(size as u64 + 1).read_to_end(&mut contents))
        .map_err(storage_error)?;
    if contents.len() != size || digest(&contents) != expected_digest {
        return Err(Error::Conflict(
            "evidence file bytes do not match their registration",
        ));
    }
    Ok(contents)
}

fn storage_error(error: std::io::Error) -> Error {
    Error::Internal(format!("evidence storage: {error}"))
}

struct StagingFile(PathBuf);

impl Drop for StagingFile {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0) {
            eprintln!("could not remove staged evidence: {error}");
        }
    }
}
