//! Recompresses a setup's payload with other zstd settings and with xz, timing each and
//! measuring what decompression costs. See docs/benchmark/compression.md.
//!
//!   payload-codecs extract SETUP RAW   the payload's uncompressed stream, as the bundler wrote it
//!   payload-codecs list SETUP          the payload's entries and their sizes
//!   payload-codecs verify SETUP        extract every entry as the installer does, checking hashes
//!   payload-codecs uninstaller SETUP OUT   write the uninstaller the setup installs
//!   payload-codecs run RAW OUT_DIR [CODEC...]   every codec below or those named, a row each
//!   payload-codecs decode CODEC FILE   (internal) decompress FILE, report time and peak memory

use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

/// liblzma's LZMA_PRESET_EXTREME.
const PRESET_EXTREME: u32 = 1 << 31;

#[derive(Clone, Copy)]
enum Codec {
    Zstd {
        level: i32,
        window_log: u32,
        workers: u32,
        long: bool,
    },
    Xz {
        preset: u32,
        x86: bool,
        threads: u32,
    },
    /// LZMA1 in the .lzma format, as NSIS and 7-Zip's LZMA: no filters, one thread.
    Lzma { dict_mib: u32 },
}

impl Codec {
    fn name(self) -> String {
        match self {
            Codec::Zstd {
                level,
                window_log,
                workers,
                long,
            } => format!(
                "zstd-{level}-w{window_log}{}{}",
                if workers > 0 {
                    format!("-mt{workers}")
                } else {
                    String::new()
                },
                if long { "-long" } else { "" }
            ),
            Codec::Xz {
                preset,
                x86,
                threads,
            } => format!(
                "xz-{}{}{}",
                if preset & PRESET_EXTREME != 0 {
                    format!("{}e", preset & !PRESET_EXTREME)
                } else {
                    preset.to_string()
                },
                if x86 { "-x86" } else { "" },
                if threads > 1 {
                    format!("-mt{threads}")
                } else {
                    String::new()
                }
            ),
            Codec::Lzma { dict_mib } => format!("lzma-9e-d{dict_mib}"),
        }
    }

    fn parse(name: &str) -> Codec {
        codecs(1)
            .into_iter()
            .chain(codecs(threads()))
            .find(|c| c.name() == name)
            .expect("known codec")
    }
}

/// Threads for the multithreaded rows: GitHub's hosted Windows runners have four.
fn threads() -> u32 {
    4
}

fn codecs(threads: u32) -> Vec<Codec> {
    let z = |level, window_log, workers, long| Codec::Zstd {
        level,
        window_log,
        workers,
        long,
    };
    vec![
        z(3, 0, 0, false),
        z(9, 0, 0, false),
        z(15, 27, 0, false),
        z(19, 27, 0, false),
        z(19, 27, threads, false),
        z(19, 27, 0, true),
        z(19, 27, threads, true),
        z(22, 27, threads, true),
        z(19, 30, threads, true),
        z(22, 30, threads, true),
        Codec::Xz {
            preset: 6,
            x86: false,
            threads: 1,
        },
        Codec::Xz {
            preset: 9 | PRESET_EXTREME,
            x86: false,
            threads: 1,
        },
        Codec::Xz {
            preset: 9 | PRESET_EXTREME,
            x86: true,
            threads: 1,
        },
        Codec::Xz {
            preset: 9 | PRESET_EXTREME,
            x86: true,
            threads,
        },
        // Smaller windows: the decoder allocates one window.
        z(19, 26, 0, false),
        z(19, 26, threads, false),
        z(19, 25, threads, false),
        z(22, 26, threads, false),
        // NSIS's default dictionary, preset 9's, and one spanning the similar cores.
        Codec::Lzma { dict_mib: 8 },
        Codec::Lzma { dict_mib: 64 },
        Codec::Lzma { dict_mib: 128 },
    ]
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("extract") => extract(Path::new(&args[2]), Path::new(&args[3])),
        Some("list") => list(Path::new(&args[2])),
        Some("verify") => verify(Path::new(&args[2])),
        Some("uninstaller") => uninstaller(Path::new(&args[2]), Path::new(&args[3])),
        Some("run") => run(Path::new(&args[2]), Path::new(&args[3])),
        Some("decode") => decode(Codec::parse(&args[2]), Path::new(&args[3])),
        _ => {
            eprintln!("usage: payload-codecs extract SETUP RAW | run RAW OUT_DIR");
            std::process::exit(2);
        }
    }
}

fn extract(setup: &Path, raw: &Path) -> io::Result<()> {
    use nyanpasu_installer_format::Placeholder;
    let bytes = std::fs::read(setup)?;
    let locator = Placeholder::read(&bytes).map_err(io::Error::other)?;
    let payload = locator.payload(&bytes).map_err(io::Error::other)?;
    let mut decoder = zstd::stream::read::Decoder::new(payload)?;
    decoder.window_log_max(27)?;
    let mut out = BufWriter::new(File::create(raw)?);
    let n = io::copy(&mut decoder, &mut out)?;
    out.flush()?;
    println!("{} compressed -> {n} raw bytes", payload.len());
    Ok(())
}

fn list(setup: &Path) -> io::Result<()> {
    use nyanpasu_installer_format::{PayloadReader, Placeholder};
    let bytes = std::fs::read(setup)?;
    let locator = Placeholder::read(&bytes).map_err(io::Error::other)?;
    let reader = PayloadReader::new(locator.payload(&bytes).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    for entry in &reader.manifest().entries {
        println!("{}	{}", entry.len, entry.path);
    }
    Ok(())
}

fn verify(setup: &Path) -> io::Result<()> {
    use nyanpasu_installer_format::{PayloadReader, Placeholder};
    let bytes = std::fs::read(setup)?;
    let locator = Placeholder::read(&bytes).map_err(io::Error::other)?;
    let start = Instant::now();
    let mut reader = PayloadReader::new(locator.payload(&bytes).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    let mut count = 0;
    while reader.next_entry().is_some() {
        reader.extract_next(&mut io::sink(), |_| {}).map_err(io::Error::other)?;
        count += 1;
    }
    reader.finish().map_err(io::Error::other)?;
    println!("{count} entries verified in {:.2} s", start.elapsed().as_secs_f64());
    Ok(())
}

fn uninstaller(setup: &Path, out: &Path) -> io::Result<()> {
    use nyanpasu_installer_format::{PayloadReader, Placeholder, uninstaller};
    let bytes = std::fs::read(setup)?;
    let locator = Placeholder::read(&bytes).map_err(io::Error::other)?;
    let reader = PayloadReader::new(locator.payload(&bytes).map_err(io::Error::other)?)
        .map_err(io::Error::other)?;
    let record = reader.manifest().uninstaller.ok_or_else(|| io::Error::other("no uninstaller"))?;
    std::fs::write(out, uninstaller::rebuild(&bytes, &record).map_err(io::Error::other)?)?;
    println!("{} bytes, certificate table {:?}", record.len, record.certificate_table);
    Ok(())
}

fn run(raw: &Path, out_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let data = std::fs::read(raw)?;
    let digest = fnv(&data);
    println!("raw {} bytes, {} threads", data.len(), threads());
    println!("codec\tbytes\tratio\tcompress_s\tdecompress_s\tdecode_peak_mib");
    // Only the named codecs when any are given after OUT_DIR.
    let only: Vec<String> = std::env::args().skip(4).collect();
    for codec in codecs(threads())
        .into_iter()
        .filter(|c| only.is_empty() || only.contains(&c.name()))
    {
        let path: PathBuf = out_dir.join(codec.name());
        let start = Instant::now();
        let mut out = BufWriter::new(File::create(&path)?);
        compress(codec, &data, &mut out)?;
        out.flush()?;
        drop(out);
        let compress_s = start.elapsed().as_secs_f64();
        let len = std::fs::metadata(&path)?.len();
        // A fresh process per decode, so its peak memory is the decoder's alone.
        let output = Command::new(std::env::current_exe()?)
            .args(["decode", &codec.name(), &path.to_string_lossy()])
            .output()?;
        let report = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = report.split_whitespace().collect();
        assert_eq!(
            fields.get(2).copied(),
            Some(digest.to_string().as_str()),
            "{} round trip",
            codec.name()
        );
        println!(
            "{}\t{len}\t{:.4}\t{compress_s:.1}\t{}\t{}",
            codec.name(),
            len as f64 / data.len() as f64,
            fields[0],
            fields[1]
        );
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

fn compress(codec: Codec, data: &[u8], out: &mut impl Write) -> io::Result<()> {
    match codec {
        Codec::Zstd {
            level,
            window_log,
            workers,
            long,
        } => {
            let mut encoder = zstd::stream::write::Encoder::new(out, level)?;
            if window_log > 0 {
                encoder.window_log(window_log)?;
            }
            if workers > 0 {
                encoder.multithread(workers)?;
            }
            encoder.long_distance_matching(long)?;
            encoder.include_checksum(true)?;
            encoder.set_pledged_src_size(Some(data.len() as u64))?;
            encoder.write_all(data)?;
            encoder.finish()?;
        }
        Codec::Xz {
            preset,
            x86,
            threads,
        } => {
            use xz2::stream::{Check, Filters, LzmaOptions, MtStreamBuilder, Stream};
            let mut filters = Filters::new();
            if x86 {
                filters.x86();
            }
            filters.lzma2(&LzmaOptions::new_preset(preset)?);
            let stream = if threads > 1 {
                MtStreamBuilder::new()
                    .threads(threads)
                    .filters(filters)
                    .check(Check::Crc64)
                    .encoder()?
            } else {
                Stream::new_stream_encoder(&filters, Check::Crc64)?
            };
            let mut encoder = xz2::write::XzEncoder::new_stream(out, stream);
            encoder.write_all(data)?;
            encoder.finish()?;
        }
        Codec::Lzma { dict_mib } => {
            use xz2::stream::{LzmaOptions, Stream};
            let mut options = LzmaOptions::new_preset(9 | PRESET_EXTREME)?;
            options.dict_size(dict_mib << 20);
            let stream = Stream::new_lzma_encoder(&options)?;
            let mut encoder = xz2::write::XzEncoder::new_stream(out, stream);
            encoder.write_all(data)?;
            encoder.finish()?;
        }
    }
    Ok(())
}

fn decode(codec: Codec, path: &Path) -> io::Result<()> {
    let input = BufReader::new(File::open(path)?);
    let before = peak_working_set();
    let start = Instant::now();
    let mut reader: Box<dyn Read> = match codec {
        Codec::Zstd { window_log, .. } => {
            let mut decoder = zstd::stream::read::Decoder::with_buffer(input)?;
            decoder.window_log_max(window_log.max(27))?;
            Box::new(decoder)
        }
        Codec::Xz { .. } => Box::new(xz2::bufread::XzDecoder::new(input)),
        Codec::Lzma { .. } => Box::new(xz2::bufread::XzDecoder::new_stream(
            input,
            xz2::stream::Stream::new_lzma_decoder(u64::MAX)?,
        )),
    };
    let mut hash = Fnv::default();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let seconds = start.elapsed().as_secs_f64();
    let peak = peak_working_set().saturating_sub(before) as f64 / (1 << 20) as f64;
    println!("{seconds:.2} {peak:.0} {}", hash.0);
    Ok(())
}

#[derive(Clone, Copy)]
struct Fnv(u64);
impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf29ce484222325)
    }
}
impl Fnv {
    fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100000001b3);
        }
    }
}
fn fnv(bytes: &[u8]) -> u64 {
    let mut hash = Fnv::default();
    hash.update(bytes);
    hash.0
}

/// The process's peak working set so far, in bytes.
fn peak_working_set() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
    }
    let mut counters = Counters {
        cb: size_of::<Counters>() as u32,
        ..Default::default()
    };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    counters.peak_working_set_size as u64
}
