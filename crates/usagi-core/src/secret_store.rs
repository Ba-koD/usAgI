//! API 키는 OS의 사용자별 암호화 저장소에만 보관. 환경 변수 모드는 디스크 기록 없음.

use std::io::{self, Error, ErrorKind};
#[cfg(windows)]
use std::path::Path;

const MAX_KEY_BYTES: usize = 512;

fn safe_id(id: &str) -> io::Result<()> {
    if (1..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        Ok(())
    } else {
        Err(Error::new(ErrorKind::InvalidInput, "invalid account id"))
    }
}

pub fn validate_key(input: &str) -> Result<String, &'static str> {
    let key = input.trim_ascii();
    if !valid_key(key) {
        return Err(crate::tr!("API 키 형식 오류", "Invalid API key format"));
    }
    Ok(key.to_owned())
}

#[cfg(any(test, target_os = "macos"))]
fn keychain_service_name(dev_build: bool, portable: bool, config_dir: &std::path::Path) -> String {
    if !dev_build && !portable { return "me.intp.usagi.apikey".into(); }
    let scope = if portable { "portable" } else { "dev" };
    let digest = crate::sha256::hex(config_dir.to_string_lossy().as_bytes());
    format!("me.intp.usagi.apikey.{scope}.{}", &digest[..16])
}

pub(crate) fn valid_key(input: &str) -> bool {
    !input.is_empty() && input.len() <= MAX_KEY_BYTES && input.bytes().all(|b| b.is_ascii_graphic())
}

pub fn mask_hint(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_ascii() && trimmed.len() >= 8 {
        format!("…{}", &trimmed[trimmed.len() - 4..])
    } else {
        "••••".into()
    }
}

pub fn storage_note() -> &'static str {
    #[cfg(windows)] { crate::tr!("Windows DPAPI 암호화 저장", "Encrypted with Windows DPAPI") }
    #[cfg(target_os = "macos")] { crate::tr!("macOS 키체인 암호화 저장", "Encrypted with macOS Keychain") }
    #[cfg(not(any(windows, target_os = "macos")))] { crate::tr!("OS 암호화 저장소 미지원 · 환경 변수 사용 가능", "OS encrypted storage unavailable · env var supported") }
}

pub fn save(id: &str, secret: &str) -> io::Result<()> {
    safe_id(id)?;
    #[cfg(all(windows, not(test)))] { save_at(&crate::config::config_dir(), id, secret) }
    #[cfg(all(target_os = "macos", not(test)))] { mac::save(id, secret) }
    #[cfg(test)] { memory::save(id, secret) }
    #[cfg(all(not(any(windows, target_os = "macos")), not(test)))] { let _ = secret; Err(Error::other("OS encrypted key storage unsupported on this platform")) }
}

pub fn load(id: &str) -> io::Result<Option<String>> {
    safe_id(id)?;
    #[cfg(all(windows, not(test)))] { load_at(&crate::config::config_dir(), id) }
    #[cfg(all(target_os = "macos", not(test)))] { mac::load(id) }
    #[cfg(test)] { memory::load(id) }
    #[cfg(all(not(any(windows, target_os = "macos")), not(test)))] { Err(Error::other("OS encrypted key storage unsupported on this platform")) }
}

pub fn delete(id: &str) -> io::Result<()> {
    safe_id(id)?;
    #[cfg(all(windows, not(test)))] { delete_at(&crate::config::config_dir(), id) }
    #[cfg(all(target_os = "macos", not(test)))] { mac::delete(id) }
    #[cfg(test)] { memory::delete(id) }
    #[cfg(all(not(any(windows, target_os = "macos")), not(test)))] { Ok(()) }
}

/// 임시 버퍼의 원문을 소멸 시 덮어씀.
pub(crate) struct Sensitive(pub Vec<u8>);
impl Drop for Sensitive {
    fn drop(&mut self) {
        for byte in &mut self.0 { unsafe { std::ptr::write_volatile(byte, 0) }; }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(windows)]
fn secret_path(dir: &Path, id: &str) -> io::Result<std::path::PathBuf> {
    safe_id(id)?;
    Ok(dir.join("secrets").join(format!("{id}.dpapi")))
}

#[cfg(windows)]
fn crypt(input: &[u8], protect: bool) -> io::Result<Sensitive> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN};
    const ENTROPY: &[u8] = b"usAgI.api-key.v1";
    let data = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr().cast_mut() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if protect {
            CryptProtectData(&data, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&data, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    if ok == 0 { return Err(Error::new(ErrorKind::InvalidData, "encrypted secret unavailable")); }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let value = Sensitive(bytes.to_vec());
    unsafe {
        for i in 0..output.cbData as usize { std::ptr::write_volatile(output.pbData.add(i), 0); }
        LocalFree(output.pbData.cast());
    }
    Ok(value)
}

#[cfg(windows)]
pub fn save_at(dir: &Path, id: &str, secret: &str) -> io::Result<()> {
    let key = Sensitive(validate_key(secret).map_err(|e| Error::new(ErrorKind::InvalidInput, e))?.into_bytes());
    let path = secret_path(dir, id)?;
    let folder = path.parent().expect("secrets parent");
    std::fs::create_dir_all(folder)?;
    if !crate::private_dir::make_private(folder) || !crate::private_dir::is_private(folder) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let encrypted = crypt(&key.0, true)?;
    let encoded = crate::b64::encode(&encrypted.0);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temp = folder.join(format!(".{id}.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    crate::private_dir::write_private(&temp, encoded.as_bytes())?;
    if path.exists() {
        if !crate::private_dir::is_private_file(&path) { let _ = std::fs::remove_file(&temp); return Err(ErrorKind::PermissionDenied.into()); }
    }
    if let Err(e) = std::fs::rename(&temp, &path) { let _ = std::fs::remove_file(&temp); return Err(e); }
    Ok(())
}

#[cfg(windows)]
pub fn load_at(dir: &Path, id: &str) -> io::Result<Option<String>> {
    let path = secret_path(dir, id)?;
    if !path.exists() { return Ok(None); }
    if !crate::private_dir::is_private_file(&path) { return Err(ErrorKind::PermissionDenied.into()); }
    let encoded = crate::usage_http::read_bounded(&path)?;
    let encoded = std::str::from_utf8(&encoded).map_err(|_| ErrorKind::InvalidData)?;
    let encrypted = Sensitive(crate::b64::decode(encoded).ok_or(ErrorKind::InvalidData)?);
    let plain = crypt(&encrypted.0, false)?;
    let key = std::str::from_utf8(&plain.0).map_err(|_| ErrorKind::InvalidData)?;
    Ok(Some(validate_key(key).map_err(|_| ErrorKind::InvalidData)?))
}

#[cfg(windows)]
pub fn delete_at(dir: &Path, id: &str) -> io::Result<()> {
    let path = secret_path(dir, id)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod memory {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    static KEYS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    pub fn save(id: &str, secret: &str) -> io::Result<()> {
        let value = validate_key(secret).map_err(|e| Error::new(ErrorKind::InvalidInput, e))?;
        KEYS.lock().unwrap().insert(id.into(), value);
        Ok(())
    }
    pub fn load(id: &str) -> io::Result<Option<String>> { Ok(KEYS.lock().unwrap().get(id).cloned()) }
    pub fn delete(id: &str) -> io::Result<()> { KEYS.lock().unwrap().remove(id); Ok(()) }
}

#[cfg(all(target_os = "macos", not(test)))]
mod mac {
    use super::*;
    use std::ffi::{c_char, c_void, CString};
    use std::ptr::{null, null_mut};
    type CF = *const c_void;
    type Dict = *mut c_void;
    const UTF8: u32 = 0x0800_0100;
    const NOT_FOUND: i32 = -25300;
    const DUPLICATE: i32 = -25299;

    fn service_name() -> String {
        keychain_service_name(crate::config::DEV_BUILD, crate::config::portable_dir().is_some(), &crate::config::config_dir())
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: CF);
        fn CFStringCreateWithCString(allocator: CF, value: *const c_char, encoding: u32) -> CF;
        fn CFDataCreate(allocator: CF, bytes: *const u8, count: isize) -> CF;
        fn CFDataGetLength(data: CF) -> isize;
        fn CFDataGetBytePtr(data: CF) -> *const u8;
        fn CFDataGetTypeID() -> usize;
        fn CFGetTypeID(value: CF) -> usize;
        fn CFDictionaryCreateMutable(allocator: CF, capacity: isize, keys: CF, values: CF) -> Dict;
        fn CFDictionarySetValue(dict: Dict, key: CF, value: CF);
        // Only their addresses are passed to CoreFoundation; neither static is read in Rust.
        static kCFTypeDictionaryKeyCallBacks: [usize; 6];
        static kCFTypeDictionaryValueCallBacks: [usize; 5];
        static kCFBooleanTrue: CF;
    }
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecItemAdd(attrs: CF, result: *mut CF) -> i32;
        fn SecItemCopyMatching(query: CF, result: *mut CF) -> i32;
        fn SecItemUpdate(query: CF, attrs: CF) -> i32;
        fn SecItemDelete(query: CF) -> i32;
        static kSecClass: CF;
        static kSecClassGenericPassword: CF;
        static kSecAttrService: CF;
        static kSecAttrAccount: CF;
        static kSecAttrAccessible: CF;
        static kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly: CF;
        static kSecValueData: CF;
        static kSecReturnData: CF;
    }
    struct Owned(CF);
    impl Drop for Owned { fn drop(&mut self) { if !self.0.is_null() { unsafe { CFRelease(self.0); } } } }
    fn string(text: &str) -> io::Result<Owned> {
        let text = CString::new(text).map_err(|_| ErrorKind::InvalidInput)?;
        let value = unsafe { CFStringCreateWithCString(null(), text.as_ptr(), UTF8) };
        if value.is_null() { Err(ErrorKind::OutOfMemory.into()) } else { Ok(Owned(value)) }
    }
    fn dict() -> io::Result<Owned> {
        let value = unsafe {
            CFDictionaryCreateMutable(
                null(), 0,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            )
        };
        if value.is_null() { Err(ErrorKind::OutOfMemory.into()) } else { Ok(Owned(value.cast())) }
    }
    fn set(dict: &Owned, key: CF, value: CF) { unsafe { CFDictionarySetValue(dict.0.cast_mut(), key, value); } }
    fn query(id: &str) -> io::Result<(Owned, Owned, Owned)> {
        let service = string(&service_name())?;
        let account = string(id)?;
        let attrs = dict()?;
        unsafe {
            set(&attrs, kSecClass, kSecClassGenericPassword);
            set(&attrs, kSecAttrService, service.0);
            set(&attrs, kSecAttrAccount, account.0);
        }
        Ok((attrs, service, account))
    }
    fn status(code: i32) -> io::Result<()> { if code == 0 { Ok(()) } else { Err(Error::new(ErrorKind::Other, format!("Keychain status {code}"))) } }
    pub fn save(id: &str, secret: &str) -> io::Result<()> {
        let key = Sensitive(validate_key(secret).map_err(|e| Error::new(ErrorKind::InvalidInput, e))?.into_bytes());
        let data = Owned(unsafe { CFDataCreate(null(), key.0.as_ptr(), key.0.len() as isize) });
        if data.0.is_null() { return Err(ErrorKind::OutOfMemory.into()); }
        let (query, _service, _account) = query(id)?;
        let attrs = dict()?;
        unsafe {
            set(&attrs, kSecValueData, data.0);
            set(&attrs, kSecAttrAccessible, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly);
        }
        let update = unsafe { SecItemUpdate(query.0, attrs.0) };
        if update == NOT_FOUND {
            let (add, _add_service, _add_account) = self::query(id)?;
            unsafe {
                set(&add, kSecValueData, data.0);
                set(&add, kSecAttrAccessible, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly);
            }
            let added = unsafe { SecItemAdd(add.0, null_mut()) };
            if added == DUPLICATE { status(unsafe { SecItemUpdate(query.0, attrs.0) }) } else { status(added) }
        } else { status(update) }
    }
    pub fn load(id: &str) -> io::Result<Option<String>> {
        let (query, _service, _account) = query(id)?;
        unsafe { set(&query, kSecReturnData, kCFBooleanTrue); }
        let mut result: CF = null();
        let code = unsafe { SecItemCopyMatching(query.0, &mut result) };
        if code == NOT_FOUND { return Ok(None); }
        status(code)?;
        let data = Owned(result);
        if data.0.is_null() || unsafe { CFGetTypeID(data.0) != CFDataGetTypeID() } { return Err(ErrorKind::InvalidData.into()); }
        let len = unsafe { CFDataGetLength(data.0) };
        if !(1..=MAX_KEY_BYTES as isize).contains(&len) { return Err(ErrorKind::InvalidData.into()); }
        let plain = Sensitive(unsafe { std::slice::from_raw_parts(CFDataGetBytePtr(data.0), len as usize) }.to_vec());
        let key = std::str::from_utf8(&plain.0).map_err(|_| ErrorKind::InvalidData)?;
        Ok(Some(validate_key(key).map_err(|_| ErrorKind::InvalidData)?))
    }
    pub fn delete(id: &str) -> io::Result<()> {
        let (query, _service, _account) = query(id)?;
        let code = unsafe { SecItemDelete(query.0) };
        if code == NOT_FOUND { Ok(()) } else { status(code) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_and_hint() {
        assert_eq!(validate_key("  sk-abcd1234  ").unwrap(), "sk-abcd1234");
        assert_eq!(validate_key("sk-test-1234 \r\n").unwrap(), "sk-test-1234");
        assert!(!valid_key(" sk-abcd1234"));
        for key in ["", " ", "a b", "a\nb", "a\rb", "a\tb", "x\u{7f}y", "키-abc", "abc\u{00a0}def", "abc\u{00a0}"] { assert!(validate_key(key).is_err()); }
        assert!(validate_key(&"x".repeat(513)).is_err());
        assert_eq!(mask_hint("sk-abcd1234"), "…1234");
        assert_eq!(mask_hint("small"), "••••");
        assert_eq!(mask_hint("éééééééé"), "••••");
    }
    #[test]
    fn keychain_scopes_never_overlap_production() {
        let path = std::path::Path::new("portable-fixture/config");
        let production = keychain_service_name(false, false, path);
        let dev = keychain_service_name(true, false, path);
        let portable = keychain_service_name(false, true, path);
        assert_eq!(production, "me.intp.usagi.apikey");
        assert_ne!(dev, production);
        assert_ne!(portable, production);
        assert_ne!(dev, portable);
        assert_eq!(dev, keychain_service_name(true, false, path));
        assert_eq!(portable, keychain_service_name(true, true, path));
    }
    #[test]
    fn rejects_unsafe_ids() {
        for id in ["", "../foo", "a/b", "a\\b", "a.b", "x y"] { assert!(safe_id(id).is_err()); }
        assert!(safe_id(&"x".repeat(81)).is_err());
        assert!(safe_id("openrouter-1").is_ok());
    }
    #[cfg(windows)]
    #[test]
    fn dpapi_round_trip_and_tamper() {
        let dir = tempfile::tempdir().unwrap();
        save_at(dir.path(), "openrouter-1", "sk-test1234").unwrap();
        assert_eq!(load_at(dir.path(), "openrouter-1").unwrap().as_deref(), Some("sk-test1234"));
        save_at(dir.path(), "openrouter-1", "sk-updated5678").unwrap();
        assert_eq!(load_at(dir.path(), "openrouter-1").unwrap().as_deref(), Some("sk-updated5678"));
        assert!(save_at(dir.path(), "../escape", "sk-test1234").is_err());
        let path = dir.path().join("secrets/openrouter-1.dpapi");
        assert!(crate::private_dir::is_private_file(&path));
        let mut encrypted = crate::b64::decode(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let last = encrypted.last_mut().unwrap();
        *last ^= 0xff;
        std::fs::write(&path, crate::b64::encode(&encrypted)).unwrap();
        assert!(load_at(dir.path(), "openrouter-1").is_err());
        delete_at(dir.path(), "openrouter-1").unwrap();
        assert_eq!(load_at(dir.path(), "openrouter-1").unwrap(), None);
    }
}
