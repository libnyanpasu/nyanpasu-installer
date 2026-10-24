use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use nyanpasu_installer_format::placeholder::EMPTY_PLACEHOLDER;

pub fn write(path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) {
    let path = path.as_ref();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

pub fn ico(pixel: [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
    bytes.extend(48u32.to_le_bytes());
    bytes.extend(22u32.to_le_bytes());
    for v in [40u32, 1, 2] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(32u16.to_le_bytes());
    for v in [0u32, 4, 0, 0, 0, 0] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(pixel);
    bytes.extend([0; 4]);
    assert_eq!(bytes.len(), 70);
    bytes
}

// A tiny PE32+ with real .text and .nyanpld sections, built without a platform
// linker so portable packing tests exercise precisely the same resource path.
pub fn pe() -> Vec<u8> {
    let mut bytes = vec![0; 0x600];
    bytes[..2].copy_from_slice(b"MZ");
    put32(&mut bytes, 0x3c, 0x80);
    bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
    put16(&mut bytes, 0x84, 0x8664);
    put16(&mut bytes, 0x86, 2);
    put16(&mut bytes, 0x94, 0xf0);
    put16(&mut bytes, 0x96, 0x22);
    let optional = 0x98;
    put16(&mut bytes, optional, 0x20b);
    put32(&mut bytes, optional + 4, 0x200);
    put32(&mut bytes, optional + 8, 0x200);
    put32(&mut bytes, optional + 16, 0x1000);
    put32(&mut bytes, optional + 20, 0x1000);
    bytes[optional + 24..optional + 32].copy_from_slice(&0x140000000u64.to_le_bytes());
    put32(&mut bytes, optional + 32, 0x1000);
    put32(&mut bytes, optional + 36, 0x200);
    put16(&mut bytes, optional + 40, 6);
    put16(&mut bytes, optional + 48, 6);
    put32(&mut bytes, optional + 56, 0x3000);
    put32(&mut bytes, optional + 60, 0x200);
    put16(&mut bytes, optional + 68, 3);
    put32(&mut bytes, optional + 108, 16);
    for (index, name, rva, offset, len, flags) in [
        (0, b".text\0\0\0", 0x1000, 0x200, 1, 0x60000020),
        (1, b".nyanpld", 0x2000, 0x400, 48, 0x40000040),
    ] {
        let section = 0x188 + index * 40;
        bytes[section..section + 8].copy_from_slice(name);
        put32(&mut bytes, section + 8, len);
        put32(&mut bytes, section + 12, rva);
        put32(&mut bytes, section + 16, 0x200);
        put32(&mut bytes, section + 20, offset);
        put32(&mut bytes, section + 36, flags);
    }
    bytes[0x200] = 0xc3;
    bytes[0x400..0x430].copy_from_slice(&EMPTY_PLACEHOLDER);
    bytes
}

fn put16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn put32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn compile(dir: &Path, source: &str, name: &str) -> PathBuf {
    let src = dir.join(format!("{name}.rs"));
    let output = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    write(&src, source);
    let mut command = Command::new("rustc");
    if cfg!(windows) {
        command.args(["-C", "target-feature=+crt-static"]);
    }
    let result = command
        .args(["--edition=2024", "--crate-name", name])
        .arg(&src)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    output
}
