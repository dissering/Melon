//! Bounded ZIP archive listing, reading, and extraction.
//! Rust port of src/update/zip_archive.cc (formerly libminizip).
//! Bounds, safety checks, and error strings match the C++: entry-count
//! and filename-size caps, unsafe-path and symlink rejection, size
//! limits checked against declared sizes, CRC validation on read, and
//! create-new extraction semantics.

use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::raw::c_char;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

extern "C" {
    fn malloc(size: usize) -> *mut std::ffi::c_void;
}

const BER: &str = "";

#[derive(Clone, Debug, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    pub uncompressed_size: u64,
    pub directory: bool,
    pub symbolic_link: bool,
}

pub fn is_safe_archive_path(path: &[u8]) -> bool {
    if path.is_empty() || path[0] == b'/' || path.contains(&0) || path.contains(&b'\\') {
        return false;
    }
    let mut begin = 0;
    while begin < path.len() {
        let end = path[begin..]
            .iter()
            .position(|b| *b == b'/')
            .map(|p| begin + p)
            .unwrap_or(path.len());
        let component = &path[begin..end];
        if component.is_empty() || component == b"." || component == b".." {
            return end == path.len() && component.is_empty();
        }
        begin = end + 1;
    }
    true
}

fn open_archive(path: &Path) -> Result<zip::ZipArchive<std::fs::File>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        _ => return Err(format!("ZIP archive is not a regular file: {}", path.display())),
    }
    let file = std::fs::File::open(path)
        .map_err(|_| format!("cannot open ZIP archive: {}", path.display()))?;
    zip::ZipArchive::new(file)
        .map_err(|_| format!("cannot open ZIP archive: {}", path.display()))
}

fn entry_from_zip(file: &zip::read::ZipFile<'_, std::fs::File>) -> Result<ZipEntry, String> {
    let raw_name = file.name_raw();
    if raw_name.is_empty() || raw_name.len() > 64 * 1024 {
        return Err("cannot read ZIP entry metadata".to_string());
    }
    let unix_mode = file.unix_mode().unwrap_or(0);
    Ok(ZipEntry {
        name: String::from_utf8_lossy(raw_name).to_string(),
        uncompressed_size: file.size(),
        directory: file.is_dir(),
        symbolic_link: unix_mode & 0o170000 == 0o120000,
    })
}

pub fn list_zip_entries(path: &Path, maximum_entries: usize) -> Result<Vec<ZipEntry>, String> {
    let mut archive = open_archive(path)?;
    let count = archive.len() as u64;
    if count as usize > maximum_entries {
        return Err("ZIP archive has an invalid or excessive entry count".to_string());
    }
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|_| "ZIP archive ended before its declared entry count".to_string())?;
        let entry = entry_from_zip(&file)?;
        if !is_safe_archive_path(entry.name.as_bytes()) || entry.symbolic_link {
            return Err(format!("ZIP archive contains an unsafe entry: {}", entry.name));
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn locate<'a>(
    archive: &'a mut zip::ZipArchive<std::fs::File>,
    entry_name: &[u8],
) -> Result<(usize, ZipEntry), String> {
    if entry_name.is_empty() || entry_name.contains(&0) {
        return Err(format!(
            "ZIP entry is missing: {}",
            String::from_utf8_lossy(entry_name)
        ));
    }
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|_| "cannot open compressed ZIP entry".to_string())?;
        if file.name_raw() == entry_name {
            let metadata = entry_from_zip(&file)?;
            return Ok((index, metadata));
        }
    }
    Err(format!(
        "ZIP entry is missing: {}",
        String::from_utf8_lossy(entry_name)
    ))
}

fn is_crc_error(e: &zip::result::ZipError) -> bool {
    let text = e.to_string().to_lowercase();
    text.contains("crc") || text.contains("checksum")
}

fn io_is_crc_error(e: &std::io::Error) -> bool {
    let text = e.to_string().to_lowercase();
    text.contains("crc") || text.contains("checksum")
}

/// Decompress the entry at `index` into `writer`, enforcing the byte
/// budget the way WriteCurrent does. Returns Err(message) on failure.
fn decompress_to(
    archive: &mut zip::ZipArchive<std::fs::File>,
    index: usize,
    maximum: usize,
    writer: &mut dyn Write,
) -> Result<usize, String> {
    let mut file = archive
        .by_index(index)
        .map_err(|_| "cannot open compressed ZIP entry".to_string())?;
    let mut buffer = vec![0u8; 128 * 1024];
    let mut written: usize = 0;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if n > maximum || written > maximum - n {
                    return Err("decompressed ZIP data exceeds its size limit".to_string());
                }
                let mut offset = 0;
                while offset < n {
                    match writer.write(&buffer[offset..n]) {
                        Ok(0) => {
                            return Err(format!(
                                "cannot write decompressed ZIP entry: {}",
                                std::io::Error::from_raw_os_error(28)
                            ))
                        }
                        Ok(w) => offset += w,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let text = e.to_string();
                            let text = match text.rfind(" (os error ") {
                                Some(at) => &text[..at],
                                None => &text,
                            };
                            return Err(format!("cannot write decompressed ZIP entry: {text}"));
                        }
                    }
                }
                written += n;
            }
            Err(e) => {
                // zip crate surfaces CRC failures as ZipError on read.
                let msg = match e.downcast::<zip::result::ZipError>() {
                    Ok(zerr) => {
                        if is_crc_error(&zerr) {
                            "ZIP entry failed its CRC check".to_string()
                        } else {
                            "cannot decompress ZIP entry".to_string()
                        }
                    }
                    Err(io_err) => {
                        if io_is_crc_error(&io_err) {
                            "ZIP entry failed its CRC check".to_string()
                        } else {
                            "cannot decompress ZIP entry".to_string()
                        }
                    }
                };
                return Err(msg);
            }
        }
    }
    Ok(written)
}

pub fn read_zip_entry(
    path: &Path,
    entry_name: &[u8],
    maximum_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut archive = open_archive(path)?;
    let (index, metadata) = locate(&mut archive, entry_name)?;
    if metadata.directory || metadata.symbolic_link || metadata.uncompressed_size > maximum_bytes as u64 {
        return Err("ZIP entry is invalid or too large".to_string());
    }
    let mut out: Vec<u8> = Vec::with_capacity(metadata.uncompressed_size as usize);
    // ReadZipEntry's own limit wording differs from WriteCurrent's.
    let mut file = archive
        .by_index(index)
        .map_err(|_| "cannot open compressed ZIP entry".to_string())?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if n > maximum_bytes || out.len() > maximum_bytes - n {
                    return Err("ZIP entry exceeds its size limit".to_string());
                }
                out.extend_from_slice(&buffer[..n]);
            }
            Err(e) => {
                let crc = io_is_crc_error(&e);
                return Err(if crc {
                    "ZIP entry failed its CRC check".to_string()
                } else {
                    "cannot decompress ZIP entry".to_string()
                });
            }
        }
    }
    Ok(out)
}

pub fn extract_zip_entry(
    path: &Path,
    entry_name: &[u8],
    destination: &Path,
    maximum_bytes: usize,
) -> Result<(), String> {
    let mut archive = open_archive(path)?;
    let (index, metadata) = locate(&mut archive, entry_name)?;
    if metadata.directory || metadata.symbolic_link || metadata.uncompressed_size > maximum_bytes as u64 {
        return Err("ZIP entry is invalid or too large".to_string());
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|_| "cannot create ZIP extraction directory".to_string())?;
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .custom_flags(0o400000 | 0o2000000)
        .mode(0o600);
    let mut file = opts
        .open(destination)
        .map_err(|_| "cannot create extracted ZIP entry".to_string())?;
    // WriteCurrent path with its limit wording.
    let result = decompress_to(&mut archive, index, maximum_bytes, &mut file);
    let synced = file.sync_all().is_ok();
    drop(file);
    match result {
        Ok(written) => {
            if !synced || written as u64 != metadata.uncompressed_size {
                let _ = std::fs::remove_file(destination);
                return Err("extracted ZIP entry is truncated".to_string());
            }
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(destination);
            Err(e)
        }
    }
}

pub fn extract_zip_prefix(
    path: &Path,
    prefix: &str,
    destination: &Path,
    maximum_total_bytes: usize,
) -> Result<usize, String> {
    let listed = list_zip_entries(path, 100000)?;
    let mut archive = open_archive(path)?;
    let mut total: usize = 0;
    let mut files = 0usize;
    for (index, entry) in listed.iter().enumerate() {
        // Verify the archive still matches the listing, entry by entry.
        let current = {
            let file = archive
                .by_index(index)
                .map_err(|_| "ZIP archive ended during extraction".to_string())?;
            entry_from_zip(&file).map_err(|_| "ZIP archive changed during extraction".to_string())?
        };
        if current.name != entry.name
            || current.uncompressed_size != entry.uncompressed_size
            || current.directory != entry.directory
            || current.symbolic_link != entry.symbolic_link
        {
            return Err("ZIP archive changed during extraction".to_string());
        }
        if !entry.name.starts_with(prefix) {
            continue;
        }
        let relative = &entry.name[prefix.len()..];
        if relative.is_empty() {
            continue;
        }
        if !is_safe_archive_path(relative.as_bytes())
            || entry.symbolic_link
            || entry.uncompressed_size > maximum_total_bytes as u64
            || total > maximum_total_bytes - entry.uncompressed_size as usize
        {
            return Err("ZIP prefix contains an unsafe or oversized entry".to_string());
        }
        let output: PathBuf = destination.join(relative);
        if entry.directory {
            std::fs::create_dir_all(&output)
                .map_err(|_| "cannot create extracted ZIP directory".to_string())?;
        } else {
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|_| "cannot create extracted ZIP directory".to_string())?;
            }
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true)
                .create_new(true)
                .custom_flags(0o400000 | 0o2000000)
                .mode(0o600);
            let mut file = opts
                .open(&output)
                .map_err(|_| "cannot create extracted ZIP entry".to_string())?;
            let result = decompress_to(
                &mut archive,
                index,
                entry.uncompressed_size as usize,
                &mut file,
            );
            drop(file);
            match result {
                Ok(written) => {
                    if written as u64 != entry.uncompressed_size {
                        let _ = std::fs::remove_file(&output);
                        return Err("extracted ZIP entry is truncated".to_string());
                    }
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&output);
                    return Err(e);
                }
            }
            total += entry.uncompressed_size as usize;
            files += 1;
        }
    }
    Ok(files)
}

// -------------------------------------------------------------- C ABI --

fn cstr_lossy(p: *const c_char) -> String {
    if p.is_null() { return String::new(); }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string()
}

fn set_err(err_out: *mut *mut c_char, msg: &str) {
    if !err_out.is_null() {
        if let Ok(cs) = CString::new(msg) {
            unsafe { *err_out = cs.into_raw() };
        }
    }
}

fn path_from(p: *const c_char) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()))
}

#[no_mangle]
pub extern "C" fn melon_zip_list(
    path: *const c_char,
    maximum_entries: usize,
) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    match list_zip_entries(&path_from(path), maximum_entries) {
        Ok(entries) => {
            let items: Vec<serde_json::Value> = entries
                .iter()
                .map(|e| {
                    serde_json::json!({
                        "name": e.name,
                        "uncompressed_size": e.uncompressed_size,
                        "directory": e.directory,
                        "symbolic_link": e.symbolic_link,
                    })
                })
                .collect();
            let doc = serde_json::json!({"error": "", "entries": items});
            CString::new(doc.to_string()).unwrap_or_default().into_raw()
        }
        Err(error) => {
            let doc = serde_json::json!({"error": error, "entries": []});
            CString::new(doc.to_string()).unwrap_or_default().into_raw()
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_zip_read(
    path: *const c_char,
    entry: *const c_char,
    maximum_bytes: usize,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
    err_out: *mut *mut c_char,
) -> i32 {
    if path.is_null() || entry.is_null() {
        return 0;
    }
    let entry_bytes = unsafe { CStr::from_ptr(entry) }.to_bytes();
    match read_zip_entry(&path_from(path), entry_bytes, maximum_bytes) {
        Ok(data) => {
            let ptr = if data.is_empty() {
                std::ptr::null_mut()
            } else {
                let raw = unsafe { malloc(data.len()) } as *mut u8;
                if raw.is_null() {
                    set_err(err_out, "cannot decompress ZIP entry");
                    return 0;
                }
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), raw, data.len());
                }
                raw
            };
            if !out_ptr.is_null() {
                unsafe { *out_ptr = ptr };
            }
            if !out_len.is_null() {
                unsafe { *out_len = data.len() };
            }
            1
        }
        Err(message) => {
            set_err(err_out, &message);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_zip_extract_entry(
    path: *const c_char,
    entry: *const c_char,
    destination: *const c_char,
    maximum_bytes: usize,
    err_out: *mut *mut c_char,
) -> i32 {
    if path.is_null() || entry.is_null() || destination.is_null() {
        return 0;
    }
    let entry_bytes = unsafe { CStr::from_ptr(entry) }.to_bytes();
    match extract_zip_entry(&path_from(path), entry_bytes, &path_from(destination), maximum_bytes) {
        Ok(()) => 1,
        Err(message) => {
            set_err(err_out, &message);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_zip_extract_prefix(
    path: *const c_char,
    prefix: *const c_char,
    destination: *const c_char,
    maximum_total_bytes: usize,
    files_out: *mut usize,
    err_out: *mut *mut c_char,
) -> i32 {
    if path.is_null() || prefix.is_null() || destination.is_null() {
        return 0;
    }
    match extract_zip_prefix(
        &path_from(path),
        &cstr_lossy(prefix),
        &path_from(destination),
        maximum_total_bytes,
    ) {
        Ok(files) => {
            if !files_out.is_null() {
                unsafe { *files_out = files };
            }
            1
        }
        Err(message) => {
            set_err(err_out, &message);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn melon_zip_is_safe_path(path: *const c_char) -> i32 {
    if path.is_null() {
        return 0;
    }
    let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
    if is_safe_archive_path(bytes) { 1 } else { 0 }
}

#[no_mangle]
pub extern "C" fn melon_zip_free_string(p: *mut c_char) {
    if !p.is_null() {
        unsafe { let _ = CString::from_raw(p); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    fn make_zip(path: &Path, entries: &[(&str, &[u8], Option<u32>)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for (name, data, mode) in entries {
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(mode.unwrap_or(0o100644));
            if name.ends_with('/') {
                writer.add_directory(*name, options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(data).unwrap();
            }
        }
        writer.finish().unwrap();
    }

    fn temp_zip(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("melon-zip-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("a.zip")
    }

    #[test]
    fn safe_path_cases() {
        for (path, safe) in [
            ("", false),
            ("/abs", false),
            ("a/b.txt", true),
            ("a/", true),
            ("a//b", false),
            ("./a", false),
            ("a/./b", false),
            ("a/../b", false),
            ("a/..", false),
            ("..", false),
            (".", false),
            ("a\\b", false),
            ("a/b/", true),
            ("assets/sub/file.so", true),
        ] {
            assert_eq!(is_safe_archive_path(path.as_bytes()), safe, "{path}");
        }
    }

    #[test]
    fn list_read_extract() {
        let path = temp_zip("basic");
        make_zip(&path, &[
            ("assets/", b"", None),
            ("assets/a.txt", b"alpha", None),
            ("lib/x.so", b"binary\x00data", None),
        ]);
        let entries = list_zip_entries(&path, 100000).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].directory);
        assert_eq!(entries[1].uncompressed_size, 5);
        assert!(!entries[2].symbolic_link);
        // Count limit.
        assert_eq!(
            list_zip_entries(&path, 2).unwrap_err(),
            "ZIP archive has an invalid or excessive entry count"
        );
        // Read back.
        assert_eq!(read_zip_entry(&path, b"assets/a.txt", 100).unwrap(), b"alpha");
        assert_eq!(read_zip_entry(&path, b"lib/x.so", 100).unwrap(), b"binary\x00data");
        // Missing entry names it.
        assert_eq!(
            read_zip_entry(&path, b"nope.txt", 100).unwrap_err(),
            "ZIP entry is missing: nope.txt"
        );
        // Directory read rejected.
        assert_eq!(
            read_zip_entry(&path, b"assets/", 100).unwrap_err(),
            "ZIP entry is invalid or too large"
        );
        // Size limit (declared).
        assert_eq!(
            read_zip_entry(&path, b"assets/a.txt", 4).unwrap_err(),
            "ZIP entry is invalid or too large"
        );
        // Extract single entry.
        let dir = path.parent().unwrap().join("out");
        std::fs::create_dir_all(&dir).unwrap();
        extract_zip_entry(&path, b"lib/x.so", &dir.join("x.so"), 100).unwrap();
        assert_eq!(std::fs::read(dir.join("x.so")).unwrap(), b"binary\x00data");
        // Destination exists: create-new fails.
        assert_eq!(
            extract_zip_entry(&path, b"lib/x.so", &dir.join("x.so"), 100).unwrap_err(),
            "cannot create extracted ZIP entry"
        );
    }

    #[test]
    fn extract_prefix_cases() {
        let path = temp_zip("prefix");
        make_zip(&path, &[
            ("assets/", b"", None),
            ("assets/a.txt", b"alpha", None),
            ("assets/sub/b.txt", b"beta", None),
            ("other/c.txt", b"gamma", None),
        ]);
        let dir = path.parent().unwrap().join("prefix-out");
        let files = extract_zip_prefix(&path, "assets/", &dir, 1000).unwrap();
        assert_eq!(files, 2);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dir.join("sub/b.txt")).unwrap(), b"beta");
        assert!(!dir.join("../other").exists());
        // Total budget: second file exceeds.
        let dir2 = path.parent().unwrap().join("prefix-out2");
        assert_eq!(
            extract_zip_prefix(&path, "assets/", &dir2, 6).unwrap_err(),
            "ZIP prefix contains an unsafe or oversized entry"
        );
    }

    #[test]
    fn unsafe_entries_rejected() {
        // Symlink entry: zip-rs masks mode type bits on write, so patch
        // the central-directory external attributes to S_IFLNK|0777.
        let path = temp_zip("symlink");
        make_zip(&path, &[("link", b"/etc/passwd", Some(0o777))]);
        {
            let mut bytes = std::fs::read(&path).unwrap();
            let sig = [0x50u8, 0x4b, 0x01, 0x02];
            let at = bytes.windows(4).position(|w| w == sig).expect("central dir");
            let mode: u32 = 0o120777;
            bytes[at + 38..at + 42].copy_from_slice(&((mode << 16).to_le_bytes()));
            std::fs::write(&path, &bytes).unwrap();
        }
        let err = list_zip_entries(&path, 100).unwrap_err();
        assert_eq!(err, "ZIP archive contains an unsafe entry: link");
        // Traversal entry.
        let path2 = temp_zip("traversal");
        make_zip(&path2, &[("../evil", b"x", None)]);
        let err = list_zip_entries(&path2, 100).unwrap_err();
        assert_eq!(err, "ZIP archive contains an unsafe entry: ../evil");
        // Not a zip / missing file.
        assert_eq!(
            list_zip_entries(&path2.with_extension("nope"), 10).unwrap_err(),
            format!("ZIP archive is not a regular file: {}", path2.with_extension("nope").display())
        );
        let bogus = path.parent().unwrap().join("bogus.zip");
        std::fs::write(&bogus, b"not a zip at all").unwrap();
        assert!(list_zip_entries(&bogus, 10).unwrap_err().starts_with("cannot open ZIP archive"));
        // Directory as archive path.
        assert!(list_zip_entries(path.parent().unwrap(), 10).unwrap_err()
            .starts_with("ZIP archive is not a regular file"));
    }

    #[test]
    fn crc_corruption_detected() {
        let path = temp_zip("crc");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file("a.txt", options).unwrap();
            writer.write_all(b"hello world hello world").unwrap();
            writer.finish().unwrap();
        }
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(5).position(|w| w == b"hello").expect("data present");
        bytes[at] ^= 0xff;
        std::fs::write(&path, &bytes).unwrap();
        let err = read_zip_entry(&path, b"a.txt", 1000).unwrap_err();
        assert_eq!(err, "ZIP entry failed its CRC check", "got: {err}");
    }
}
