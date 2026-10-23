# Installer format, payload version 3

The crate is portable and performs no filesystem or Windows API operations.
Consumers supply `Read`/`Write` streams and extraction destinations through their
own filesystem ports.

Embed one `embed_placeholder!(pub PAYLOAD_LOCATOR)` at the stub composition root
and reference it with `std::hint::black_box(&PAYLOAD_LOCATOR)`. The macro emits a
`#[used]` static in `.nyanpld`. The 48-byte block contains, in order:

| Offset | Field |
| --- | --- |
| 0 | 8-byte distinctive magic |
| 8 | little-endian u64 payload offset |
| 16 | little-endian u64 compressed payload length |
| 24 | little-endian u16 format version (3) |
| 26 | little-endian u16 flags (0) |
| 28 | 20 reserved zero bytes |

`Placeholder::find` returns `None` for missing/ambiguous markers; `locate` gives
the diagnostic error the plan also requests. For PE inputs, uniqueness is checked
inside `.nyanpld`. Searching the whole setup is incorrect: the compressed bare
uninstaller can contain the same magic as literal bytes. Non-PE fixtures use the
entire input. `read` validates version, flags, reserved bytes and payload bounds.
`patch_writer` supports appending a large payload without reading it back into
memory. Trailing Authenticode certificates are outside the declared payload.

The payload is one zstd frame (level 19, window log 27, checksum enabled). Its
decompressed bytes are a u32 little-endian postcard-header length, the complete
`InstallManifest`, then entry contents in order. The header limit is 16 MiB.
Entries identify installed files, the auxiliary bootstrapper, or auxiliary license
text. Known Folder placeholders in `InstallerOptions` stay literal.

`PayloadReader::new` reads metadata before extraction. Inspect `next_entry`, open
a destination in staging, and call `extract_next`. The reader checks each length
and SHA-256 while copying in 64 KiB chunks; progress includes all entries and uses
zero-based indices. It also checks the final zstd trailer and rejects extra frames
or content. Call `finish` to reject an incomplete extraction. Never commit staging
output after an error; a failed reader cannot continue.

`InstallRecord::{from_json,to_json}` validate record versions and Windows-relative
paths, including case collisions and file/directory conflicts. `from_manifest`
takes the actual scope and records full product identity/options plus installed entries only; `KnownNsisFileSet::paths` accepts the consumer's resolved
main/sidecar/resource/fixed-runtime file set and adds `uninstall.exe`. The engine
owns creation and removal of the record file itself.

JSON records remain version 2 with defaulted optional cleanup fields. A configured
service now requires its SCM `name`; pre-release records containing a service without
that name are rejected and must be regenerated. Payload version 3 adds graceful
process shutdown, proxy ownership, the SCM service name and AppDir pointer. Repack
with a matching version-3 stub; the postcard layout is not backward compatible.
