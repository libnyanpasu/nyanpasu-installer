//! Uncompressed payload format: `NYPL`, u32 entry count, then per entry a u16 UTF-8 name length,
//! the name, a u64 data length and the data. All integers are little-endian.
//!
//! Decompression is independent of the GUI choice, so the benchmark stores files uncompressed and
//! simulates decompression cost with a rate limit instead.

use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::Path,
};

const MAGIC: &[u8; 4] = b"NYPL";

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub len: u64,
}

/// Where the payload bytes come from.
#[derive(Clone, Debug)]
pub enum Source {
    File(std::path::PathBuf),
    /// Deterministic synthetic files, used when no payload file is given.
    Builtin {
        files: u32,
        file_len: u64,
    },
}

impl Default for Source {
    fn default() -> Self {
        Self::Builtin {
            files: 40,
            file_len: 256 * 1024,
        }
    }
}

pub fn write_payload(path: &Path, entries: &[(String, Vec<u8>)]) -> io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(MAGIC)?;
    out.write_all(&(entries.len() as u32).to_le_bytes())?;
    for (name, data) in entries {
        let name = name.as_bytes();
        out.write_all(&(name.len() as u16).to_le_bytes())?;
        out.write_all(name)?;
        out.write_all(&(data.len() as u64).to_le_bytes())?;
        out.write_all(data)?;
    }
    out.flush()
}

/// Deterministic, poorly compressible filler so the payload resembles binaries.
pub fn filler(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut data = Vec::with_capacity(len);
    while data.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(len);
    data
}

/// Sequential reader over a payload, yielding each entry's header followed by its bytes.
pub struct Reader {
    inner: Inner,
    remaining_entries: u32,
    total: u64,
}

enum Inner {
    File(BufReader<File>),
    Builtin { index: u32, file_len: u64 },
}

impl Reader {
    pub fn open(source: &Source) -> io::Result<Self> {
        match source {
            Source::File(path) => {
                let file = File::open(path)?;
                let total = file.metadata()?.len();
                let mut file = BufReader::with_capacity(1 << 20, file);
                let mut magic = [0; 4];
                file.read_exact(&mut magic)?;
                if &magic != MAGIC {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "not a NYPL payload",
                    ));
                }
                let count = read_u32(&mut file)?;
                Ok(Self {
                    inner: Inner::File(file),
                    remaining_entries: count,
                    total,
                })
            }
            Source::Builtin { files, file_len } => Ok(Self {
                inner: Inner::Builtin {
                    index: 0,
                    file_len: *file_len,
                },
                remaining_entries: *files,
                total: u64::from(*files) * file_len,
            }),
        }
    }

    /// Approximate number of bytes to be written; used as the progress denominator.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Reads the next entry header. The caller must consume exactly `len` bytes with
    /// [`Reader::read_data`] before calling this again.
    pub fn next_entry(&mut self) -> io::Result<Option<Entry>> {
        if self.remaining_entries == 0 {
            return Ok(None);
        }
        self.remaining_entries -= 1;
        match &mut self.inner {
            Inner::File(file) => {
                let mut len = [0; 2];
                file.read_exact(&mut len)?;
                let mut name = vec![0; usize::from(u16::from_le_bytes(len))];
                file.read_exact(&mut name)?;
                let name = String::from_utf8(name)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                let len = read_u64(file)?;
                Ok(Some(Entry { name, len }))
            }
            Inner::Builtin { index, file_len } => {
                *index += 1;
                Ok(Some(Entry {
                    name: format!("resources/builtin-{index:03}.bin"),
                    len: *file_len,
                }))
            }
        }
    }

    pub fn read_data(&mut self, buf: &mut [u8], entry_offset: u64) -> io::Result<()> {
        match &mut self.inner {
            Inner::File(file) => file.read_exact(buf),
            Inner::Builtin { index, .. } => {
                let filler = filler(u64::from(*index) ^ entry_offset, buf.len());
                buf.copy_from_slice(&filler);
                Ok(())
            }
        }
    }
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
