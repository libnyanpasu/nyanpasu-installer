use std::io::{self, Cursor};

use nyanpasu_installer_format::{
    Entry, EntryKind, InstallManifest, InstallMode, InstallRecord, InstallerOptions,
    KnownNsisFileSet, PayloadReader, Placeholder, WebView2Mode,
    manifest::validate_relative_path,
    payload::{Error, MAX_HEADER_LEN},
    placeholder::{EMPTY_PLACEHOLDER, FORMAT_VERSION},
    write_payload,
};
use sha2::{Digest, Sha256};

fn manifest() -> InstallManifest {
    InstallManifest {
        format_version: FORMAT_VERSION,
        product_name: "Test Product".into(),
        version: "2.0.0-rc.2+test".into(),
        identifier: "invalid.test.installer".into(),
        manufacturer: "Test".into(),
        main_binary_name: "test.exe".into(),
        install_mode: InstallMode::Both,
        allow_downgrades: true,
        vc_runtime: None,
        vc_redist: None,
        webview2: WebView2Mode::Download,
        installer: InstallerOptions::default(),
        entries: vec![
            Entry {
                path: "test.exe".into(),
                len: 3,
                sha256: Sha256::digest(b"app").into(),
                kind: EntryKind::InstalledFile,
            },
            Entry {
                path: "resources/日本語.txt".into(),
                len: 0,
                sha256: Sha256::digest(b"").into(),
                kind: EntryKind::InstalledFile,
            },
            Entry {
                path: "license.txt".into(),
                len: 3,
                sha256: Sha256::digest(b"GPL").into(),
                kind: EntryKind::License,
            },
        ],
        uninstaller: None,
    }
}

fn payload(manifest: &InstallManifest) -> Vec<u8> {
    write_payload(Vec::new(), manifest, |entry| {
        Ok(Cursor::new(match entry.path.as_str() {
            "test.exe" => b"app".as_slice(),
            "license.txt" => b"GPL",
            _ => b"",
        }))
    })
    .unwrap()
}

fn consume(bytes: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
    let mut reader = PayloadReader::new(bytes)?;
    let mut entries = Vec::new();
    while reader.next_entry().is_some() {
        let mut output = Vec::new();
        reader.extract_next(&mut output, |_| {})?;
        entries.push(output);
    }
    reader.finish()?;
    Ok(entries)
}

#[test]
fn round_trip_and_progress() {
    let manifest = manifest();
    let bytes = payload(&manifest);
    let mut reader = PayloadReader::new(Cursor::new(bytes)).unwrap();
    assert_eq!(reader.manifest(), &manifest);
    let mut progress = Vec::new();
    for (index, expected) in [b"app".as_slice(), b"", b"GPL"].into_iter().enumerate() {
        let mut content = Vec::new();
        assert_eq!(reader.next_entry(), Some(&manifest.entries[index]));
        let entry = reader
            .extract_next(&mut content, |p| progress.push(p))
            .unwrap()
            .unwrap();
        assert_eq!(entry, manifest.entries[index]);
        assert_eq!(content, expected);
    }
    assert!(
        reader
            .extract_next(&mut io::sink(), |_| {})
            .unwrap()
            .is_none()
    );
    reader.finish().unwrap();
    assert_eq!(progress.last().unwrap().bytes_done, 6);
    assert!(progress.iter().all(|p| p.bytes_total == 6));
    assert!(
        progress
            .windows(2)
            .all(|p| p[0].bytes_done <= p[1].bytes_done)
    );
    assert_eq!(progress.last().unwrap().entry_index, 2);
}

#[test]
fn corrupt_content_is_detected_by_hash_without_zstd_checksum() {
    let mut raw = zstd::stream::decode_all(payload(&manifest()).as_slice()).unwrap();
    let header_len = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    raw[4 + header_len] ^= 1;
    let corrupt = zstd::stream::encode_all(raw.as_slice(), 1).unwrap();
    assert!(matches!(consume(&corrupt), Err(Error::VerifyHash { path, .. }) if path == "test.exe"));
}

#[test]
fn every_truncation_and_corrupt_checksum_is_rejected() {
    let bytes = payload(&manifest());
    for len in 0..bytes.len() {
        assert!(
            consume(&bytes[..len]).is_err(),
            "accepted truncated length {len}"
        );
    }
    let mut bytes = bytes;
    *bytes.last_mut().unwrap() ^= 1;
    assert!(consume(&bytes).is_err());
}

#[test]
fn unsupported_manifest_version_and_trailing_content_are_rejected() {
    let mut manifest = manifest();
    manifest.format_version += 1;
    assert!(write_payload(Vec::new(), &manifest, |_| Ok(io::empty())).is_err());
    let header = postcard::to_allocvec(&manifest).unwrap();
    let mut raw = (header.len() as u32).to_le_bytes().to_vec();
    raw.extend(header);
    assert!(matches!(
        consume(&zstd::stream::encode_all(raw.as_slice(), 1).unwrap()),
        Err(Error::ValidateManifest { .. })
    ));
    let mut raw = zstd::stream::decode_all(payload(&crate::manifest()).as_slice()).unwrap();
    raw.push(42);
    assert!(matches!(
        consume(&zstd::stream::encode_all(raw.as_slice(), 1).unwrap()),
        Err(Error::TrailingContent)
    ));
    let huge = zstd::stream::encode_all(((MAX_HEADER_LEN + 1) as u32).to_le_bytes().as_slice(), 1)
        .unwrap();
    assert!(matches!(
        PayloadReader::new(huge.as_slice()),
        Err(Error::HeaderLength { .. })
    ));
}

#[test]
fn writer_detects_changed_sources_and_reader_cannot_skip_failures() {
    let manifest = manifest();
    for content in [b"ap".as_slice(), b"apps", b"bad"] {
        assert!(write_payload(Vec::new(), &manifest, |_| Ok(Cursor::new(content))).is_err());
    }
    let bytes = payload(&manifest);
    let mut reader = PayloadReader::new(bytes.as_slice()).unwrap();
    let fail = io::Error::other("injected");
    struct Broken(io::Error);
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(self.0.kind(), "injected"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    assert!(reader.extract_next(&mut Broken(fail), |_| {}).is_err());
    assert!(matches!(
        reader.extract_next(&mut io::sink(), |_| {}),
        Err(Error::ContinueFailedReader)
    ));
    assert!(
        PayloadReader::new(bytes.as_slice())
            .unwrap()
            .finish()
            .is_err()
    );
}

#[test]
fn placeholder_unique_patch_read_and_trailing_signature() {
    assert!(Placeholder::find(b"no locator").is_none());
    assert!(Placeholder::patch(&mut [0; 100], 48, 1).is_err());
    let mut bytes = b"fake stub".to_vec();
    bytes.extend(EMPTY_PLACEHOLDER);
    assert_eq!(Placeholder::find(&bytes), Some(9));
    assert_eq!(Placeholder::read(&bytes).unwrap().payload_len, 0);
    let offset = bytes.len();
    bytes.extend(b"payload");
    Placeholder::patch(&mut bytes, offset as u64, 7).unwrap();
    bytes.extend(b"a certificate appended by signing");
    let locator = Placeholder::read(&bytes).unwrap();
    assert_eq!(locator.payload(&bytes).unwrap(), b"payload");
    assert_eq!(bytes.len() - offset - 7, 33);
    let mut duplicate = bytes.clone();
    duplicate.extend(EMPTY_PLACEHOLDER);
    assert!(Placeholder::find(&duplicate).is_none());
    assert!(Placeholder::read(&duplicate).is_err());
    assert!(Placeholder::patch(&mut duplicate, offset as u64, 7).is_err());
    assert!(Placeholder::read(&EMPTY_PLACEHOLDER[..10]).is_err());
    bytes[9 + 24] = 255;
    assert!(Placeholder::read(&bytes).is_err());
}

#[test]
fn seekable_locator_patching_and_wire_enum_values() {
    use strum::IntoEnumIterator;

    let stub = EMPTY_PLACEHOLDER.to_vec();
    let mut file = Cursor::new([stub.as_slice(), b"payload", b"signature"].concat());
    Placeholder::patch_writer(&stub, &mut file, 48, 7).unwrap();
    let bytes = file.into_inner();
    assert_eq!(
        Placeholder::read(&bytes).unwrap().payload(&bytes).unwrap(),
        b"payload"
    );
    for mode in InstallMode::iter() {
        assert_eq!(postcard::to_allocvec(&mode).unwrap(), [mode as u8]);
    }
    for mode in WebView2Mode::iter() {
        assert_eq!(postcard::to_allocvec(&mode).unwrap(), [mode as u8]);
    }
    for kind in EntryKind::iter() {
        assert_eq!(postcard::to_allocvec(&kind).unwrap(), [kind as u8]);
    }
}

#[test]
fn json_record_known_nsis_and_path_validation() {
    let record = InstallRecord::from_manifest(
        &manifest(),
        Default::default(),
        std::path::Path::new("/test"),
    )
    .unwrap();
    assert_eq!(record.installed_paths, ["test.exe", "resources/日本語.txt"]);
    assert_eq!(
        InstallRecord::from_json(&record.to_json().unwrap()).unwrap(),
        record
    );
    let known = KnownNsisFileSet {
        main_binary_name: "old.exe".into(),
        external_binaries: vec!["sidecar.exe".into()],
        resources: vec!["resources/a.txt".into()],
        fixed_webview2_files: vec!["WebView2/runtime.dll".into()],
    }
    .paths();
    assert_eq!(known.len(), 5);
    let mut record = record;
    assert_eq!(record.product_name, "Test Product");
    assert_eq!(record.identifier, "invalid.test.installer");
    record.format_version += 1;
    assert!(InstallRecord::from_json(&serde_json::to_vec(&record).unwrap()).is_err());
    for path in [
        "",
        "../x",
        "/x",
        "a//b",
        "a/./b",
        "C:/x",
        "a\\b",
        "a:stream",
        "a.",
        "a ",
        "NUL.txt",
        "com1",
        "LPT².txt",
    ] {
        assert!(validate_relative_path(path).is_err(), "accepted {path}");
    }
    for paths in [vec!["a", "A"], vec!["a", "a/b"]] {
        assert!(nyanpasu_installer_format::manifest::validate_paths(paths).is_err());
    }
}

#[test]
fn empty_payload_large_entry_streaming_and_single_frame_boundary() {
    let mut empty = manifest();
    empty.entries.clear();
    let bytes = payload(&empty);
    assert!(consume(&bytes).unwrap().is_empty());
    let mut concatenated = bytes.clone();
    concatenated.extend(zstd::stream::encode_all(io::empty(), 1).unwrap());
    assert!(matches!(
        consume(&concatenated),
        Err(Error::TrailingContent)
    ));

    let content: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
    let mut manifest = manifest();
    manifest.entries.truncate(1);
    manifest.entries[0].len = content.len() as u64;
    manifest.entries[0].sha256 = Sha256::digest(&content).into();
    let bytes = write_payload(Vec::new(), &manifest, |_| Ok(Cursor::new(&content))).unwrap();
    let mut reader = PayloadReader::new(bytes.as_slice()).unwrap();
    let mut progress = Vec::new();
    let mut output = Vec::new();
    reader
        .extract_next(&mut output, |p| progress.push(p))
        .unwrap();
    reader.finish().unwrap();
    assert_eq!(output, content);
    assert!(progress.len() >= 5);
    assert!(
        progress
            .windows(2)
            .all(|p| p[1].bytes_done - p[0].bytes_done <= 64 * 1024)
    );
}

#[test]
fn uninstall_record_rejects_unknown_versions_and_unsafe_integration_identity() {
    let mut m = manifest();
    m.installer.integrations.run_value = Some("Test Run".into());
    m.installer.integrations.protocols = vec!["test-scheme".into()];
    m.installer.processes.names = vec!["test.exe".into()];
    m.installer.service = Some(nyanpasu_installer_format::manifest::ServiceOptions {
        name: "nyanpasu-installer-test-service".into(),
        path: "{ProgramData}/test/service.exe".into(),
        data_dir: "{ProgramData}/test".into(),
    });
    m.installer.app_data.dirs = vec!["{AppData}/test".into()];
    let record = InstallRecord::from_manifest(
        &m,
        nyanpasu_installer_format::record::Scope::AllUsers,
        std::path::Path::new("/test"),
    )
    .unwrap();
    let decoded = InstallRecord::from_json(&record.to_json().unwrap()).unwrap();
    assert_eq!(decoded.installer, m.installer);
    assert_eq!(
        decoded.scope,
        nyanpasu_installer_format::record::Scope::AllUsers
    );
    let mut old = serde_json::to_value(&record).unwrap();
    old["format_version"] = serde_json::json!(2);
    for field in [
        "fixed_webview",
        "instance",
        "receipts",
        "hashes",
        "extensions",
    ] {
        old.as_object_mut().unwrap().remove(field);
    }
    let old = InstallRecord::from_json(&serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(old.extensions.is_empty() && !old.receipts.path_owned);
    for version in [0, 1, 4, u16::MAX] {
        let mut record = record.clone();
        record.format_version = version;
        assert!(InstallRecord::from_json(&serde_json::to_vec(&record).unwrap()).is_err());
    }
    let mut record = record;
    record.installer.integrations.protocols = vec!["../unrelated".into()];
    assert!(record.to_json().is_err());
}

/// A PE32+ whose `.nyanpld` section holds an unpatched locator.
fn stub() -> Vec<u8> {
    let mut bytes = vec![0; 0x400];
    let put = |bytes: &mut Vec<u8>, at: usize, value: &[u8]| {
        bytes[at..at + value.len()].copy_from_slice(value)
    };
    put(&mut bytes, 0, b"MZ");
    put(&mut bytes, 0x3c, &0x80u32.to_le_bytes());
    put(&mut bytes, 0x80, b"PE\0\0");
    put(&mut bytes, 0x86, &1u16.to_le_bytes());
    put(&mut bytes, 0x94, &0xf0u16.to_le_bytes());
    put(&mut bytes, 0x98, &0x20bu16.to_le_bytes());
    put(&mut bytes, 0x98 + 108, &16u32.to_le_bytes());
    let section = 0x98 + 0xf0;
    put(&mut bytes, section, b".nyanpld");
    put(&mut bytes, section + 16, &0x200u32.to_le_bytes());
    put(&mut bytes, section + 20, &0x200u32.to_le_bytes());
    put(&mut bytes, 0x200, &EMPTY_PLACEHOLDER);
    bytes
}

#[test]
fn the_setup_head_rebuilds_the_signed_uninstaller() {
    use nyanpasu_installer_format::uninstaller::{self, Error};
    const CHECKSUM: usize = 0x98 + 64;
    const CERTIFICATES: usize = 0x98 + 112 + 4 * 8;
    let set = |bytes: &mut Vec<u8>, at: usize, value: u32| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes())
    };
    // Signed as signtool would: a checksum and a certificate table ending the file.
    let mut signed = stub();
    set(&mut signed, CHECKSUM, 0x1234);
    let len = signed.len() as u32;
    set(&mut signed, CERTIFICATES, len);
    set(&mut signed, CERTIFICATES + 4, 16);
    signed.extend(*b"STUBCERTIFICATE!");
    let (head, record) = uninstaller::head(&signed).unwrap();
    assert_eq!(&head[CERTIFICATES..CERTIFICATES + 8], &[0; 8]);
    // The setup: payload appended and located, then signed itself.
    let mut setup = [head.clone(), b"PAYLOAD".to_vec()].concat();
    Placeholder::patch(&mut setup, head.len() as u64, 7).unwrap();
    set(&mut setup, CHECKSUM, 0x9999);
    let len = setup.len() as u32;
    set(&mut setup, CERTIFICATES, len);
    set(&mut setup, CERTIFICATES + 4, 8);
    setup.extend(*b"SETUPSIG");
    let rebuilt = uninstaller::rebuild(&setup, &record).unwrap();
    assert_eq!(rebuilt, signed);
    assert_eq!(Placeholder::read(&rebuilt).unwrap().payload_len, 0);

    // A changed byte, or a certificate table that does not end the stub, is refused.
    setup[0x300] ^= 1;
    assert!(matches!(
        uninstaller::rebuild(&setup, &record),
        Err(Error::VerifyHash)
    ));
    signed.push(0);
    assert!(matches!(
        uninstaller::head(&signed),
        Err(Error::ReadCertificates { .. })
    ));
    // Unsigned stubs keep an empty certificate table entry.
    let (_, unsigned) = uninstaller::head(&stub()).unwrap();
    assert_eq!(unsigned.certificate_table, [0, 0]);
}
