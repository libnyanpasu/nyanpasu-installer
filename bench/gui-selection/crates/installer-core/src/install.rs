//! Installation worker. Runs on its own thread and reports [`Event`]s through a sink that each
//! PoC forwards to its UI thread.

use std::{
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::payload::{Reader, Source};

/// Progress events are coalesced to at most one per frame so every UI receives the same rate.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(16);
const CHUNK: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct Plan {
    pub source: Source,
    pub target: PathBuf,
    /// Process to wait for before touching files (update handoff).
    pub wait_pid: Option<u32>,
    /// Executable started after a successful installation, always without elevation.
    pub relaunch: Option<PathBuf>,
    pub rate_bytes_per_sec: Option<u64>,
}

impl Plan {
    pub fn from_args(args: &crate::cli::Args) -> Self {
        Self {
            source: args.payload.clone().map(Source::File).unwrap_or_default(),
            target: args.target_dir(),
            wait_pid: args.wait_pid,
            relaunch: args.relaunch.clone(),
            rate_bytes_per_sec: args.rate_mib.map(|mib| mib * 1024 * 1024),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
    Failed(String),
}

#[derive(Clone, Debug)]
pub enum Event {
    WaitingForProcess,
    Progress { done: u64, total: u64, file: String },
    Finished(Outcome),
}

impl Event {
    /// Fraction in `0.0..=1.0` for progress bars.
    pub fn fraction(done: u64, total: u64) -> f32 {
        if total == 0 {
            1.0
        } else {
            (done as f64 / total as f64).min(1.0) as f32
        }
    }
}

/// Handle to a running installation.
#[derive(Clone)]
pub struct Job {
    cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn start(plan: Plan, sink: impl Fn(Event) + Send + 'static) -> Job {
    let cancel = Arc::new(AtomicBool::new(false));
    let job = Job {
        cancel: cancel.clone(),
    };
    thread::Builder::new()
        .name("install".to_owned())
        .spawn(move || {
            let outcome = match run(&plan, &cancel, &sink) {
                Ok(()) if cancel.load(Ordering::Relaxed) => Outcome::Cancelled,
                Ok(()) => match &plan.relaunch {
                    Some(exe) => match crate::elevation::spawn_unelevated(exe, &[]) {
                        Ok(_) => Outcome::Done,
                        Err(e) => Outcome::Failed(format!("relaunch {}: {e}", exe.display())),
                    },
                    None => Outcome::Done,
                },
                Err(e) => Outcome::Failed(e.to_string()),
            };
            sink(Event::Finished(outcome));
        })
        .expect("spawn install thread");
    job
}

fn run(plan: &Plan, cancel: &AtomicBool, sink: &impl Fn(Event)) -> io::Result<()> {
    if let Some(pid) = plan.wait_pid {
        sink(Event::WaitingForProcess);
        crate::elevation::wait_for_process_exit(pid)?;
    }

    let mut reader = Reader::open(&plan.source)?;
    let total = reader.total();
    let started = Instant::now();
    let mut done = 0u64;
    let mut last_event = Instant::now() - PROGRESS_INTERVAL;
    let mut buf = vec![0u8; CHUNK];
    fs::create_dir_all(&plan.target)?;

    while let Some(entry) = reader.next_entry()? {
        let path = safe_join(&plan.target, &entry.name)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = io::BufWriter::with_capacity(CHUNK, fs::File::create(&path)?);
        let mut offset = 0u64;
        while offset < entry.len {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let n = usize::try_from(entry.len - offset).map_or(CHUNK, |rest| rest.min(CHUNK));
            reader.read_data(&mut buf[..n], offset)?;
            file.write_all(&buf[..n])?;
            offset += n as u64;
            done += n as u64;

            if let Some(rate) = plan.rate_bytes_per_sec {
                let due = Duration::from_secs_f64(done as f64 / rate as f64);
                if let Some(wait) = due.checked_sub(started.elapsed()) {
                    thread::sleep(wait);
                }
            }
            if last_event.elapsed() >= PROGRESS_INTERVAL {
                last_event = Instant::now();
                sink(Event::Progress {
                    done,
                    total,
                    file: entry.name.clone(),
                });
            }
        }
        file.flush()?;
    }
    sink(Event::Progress {
        done: total,
        total,
        file: String::new(),
    });
    Ok(())
}

fn safe_join(base: &Path, name: &str) -> io::Result<PathBuf> {
    let relative = Path::new(name);
    if relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        Ok(base.join(relative))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsafe entry name: {name}"),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::payload::write_payload;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("installer-core-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run_to_end(plan: Plan) -> (Vec<Event>, Outcome) {
        let (tx, rx) = mpsc::channel();
        start(plan, move |e| tx.send(e).unwrap());
        let mut events = Vec::new();
        loop {
            match rx.recv().unwrap() {
                Event::Finished(outcome) => return (events, outcome),
                e => events.push(e),
            }
        }
    }

    #[test]
    fn extracts_payload_file() {
        let dir = temp_dir("extract");
        let payload = dir.join("payload.bin");
        write_payload(
            &payload,
            &[
                ("a.txt".to_owned(), b"hello".to_vec()),
                ("sub/b.bin".to_owned(), vec![7; 600_000]),
            ],
        )
        .unwrap();
        let target = dir.join("out");
        let (events, outcome) = run_to_end(Plan {
            source: Source::File(payload),
            target: target.clone(),
            wait_pid: None,
            relaunch: None,
            rate_bytes_per_sec: None,
        });
        assert_eq!(outcome, Outcome::Done);
        assert_eq!(fs::read(target.join("a.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(target.join("sub/b.bin")).unwrap().len(), 600_000);
        assert!(matches!(events.last(), Some(Event::Progress { file, .. }) if file.is_empty()));
    }

    #[test]
    fn rejects_parent_components() {
        let dir = temp_dir("unsafe");
        let payload = dir.join("payload.bin");
        write_payload(&payload, &[("../escape.txt".to_owned(), b"x".to_vec())]).unwrap();
        let (_, outcome) = run_to_end(Plan {
            source: Source::File(payload),
            target: dir.join("out"),
            wait_pid: None,
            relaunch: None,
            rate_bytes_per_sec: None,
        });
        assert!(matches!(outcome, Outcome::Failed(_)));
        assert!(!dir.join("escape.txt").exists());
    }

    #[test]
    fn cancel_stops_extraction() {
        let dir = temp_dir("cancel");
        let (tx, rx) = mpsc::channel();
        let job = start(
            Plan {
                source: Source::Builtin {
                    files: 100,
                    file_len: 1024 * 1024,
                },
                target: dir.join("out"),
                wait_pid: None,
                relaunch: None,
                rate_bytes_per_sec: Some(4 * 1024 * 1024),
            },
            move |e| tx.send(e).unwrap(),
        );
        job.cancel();
        let outcome = loop {
            if let Event::Finished(outcome) = rx.recv().unwrap() {
                break outcome;
            }
        };
        assert_eq!(outcome, Outcome::Cancelled);
    }

    #[test]
    fn waits_for_process_exit() {
        let dir = temp_dir("wait");
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping -n 2 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        let started = Instant::now();
        let (_, outcome) = run_to_end(Plan {
            source: Source::Builtin {
                files: 1,
                file_len: 16,
            },
            target: dir.join("out"),
            wait_pid: Some(child.id()),
            relaunch: None,
            rate_bytes_per_sec: None,
        });
        assert_eq!(outcome, Outcome::Done);
        assert!(
            child.try_wait().unwrap().is_some(),
            "worker must not finish before the process"
        );
        assert!(started.elapsed() >= Duration::from_millis(500));
    }
}
