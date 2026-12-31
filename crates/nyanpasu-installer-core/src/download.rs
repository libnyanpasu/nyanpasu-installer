//! Shared dependency acquisition port. Fakes never need a network or Windows.
use crate::events::{DependencyKind, Events};
use std::{io, path::Path};
pub trait Download: Send {
    fn download(
        &mut self,
        url: &str,
        path: &Path,
        kind: DependencyKind,
        events: &mut dyn Events,
    ) -> io::Result<()>;
}

/// Stream bytes with cooperative cancellation; completion is independent of progress ticks.
pub fn transfer(
    input: &mut dyn io::Read,
    output: &mut dyn io::Write,
    total: Option<u64>,
    kind: DependencyKind,
    events: &mut dyn Events,
) -> io::Result<()> {
    use crate::events::{DependencyState, Event};
    events.emit(Event::DownloadStarted { kind });
    events.emit(Event::Dependency {
        kind,
        state: DependencyState::Downloading { done: 0, total },
    });
    let mut done = 0;
    let mut bytes = [0; 64 * 1024];
    loop {
        if events.cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "download cancelled",
            ));
        }
        let len = input.read(&mut bytes)?;
        if len == 0 {
            break;
        }
        output.write_all(&bytes[..len])?;
        done += len as u64;
        events.emit(Event::Dependency {
            kind,
            state: DependencyState::Downloading { done, total },
        });
    }
    if total.is_some_and(|total| total != done) {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "download length differs from Content-Length",
        ));
    }
    output.flush()?;
    events.emit(Event::Downloaded { kind, len: done });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{DependencyState, Event};
    #[derive(Default)]
    struct Recorder {
        events: Vec<Event>,
        cancel: bool,
    }
    impl Events for Recorder {
        fn emit(&mut self, event: Event) {
            self.events.push(event);
        }
        fn cancelled(&self) -> bool {
            self.cancel
        }
    }
    #[test]
    fn completion_requires_success_and_supports_unknown_lengths_and_cancellation() {
        use strum::IntoEnumIterator;
        for kind in DependencyKind::iter() {
            for total in [None, Some(150000)] {
                let bytes = vec![7; 150000];
                let mut events = Recorder::default();
                let mut output = vec![];
                transfer(&mut bytes.as_slice(), &mut output, total, kind, &mut events).unwrap();
                assert_eq!(output, bytes);
                assert_eq!(
                    events.events.last(),
                    Some(&Event::Downloaded { kind, len: 150000 })
                );
                assert!(events.events.iter().any(|e| matches!(
                    e,
                    Event::Dependency {
                        state: DependencyState::Downloading { done: 65536, .. },
                        ..
                    }
                )));
            }
            for cancel in [false, true] {
                let mut events = Recorder {
                    cancel,
                    ..Default::default()
                };
                assert!(
                    transfer(
                        &mut b"short".as_slice(),
                        &mut vec![],
                        Some(10),
                        kind,
                        &mut events
                    )
                    .is_err()
                );
                assert!(
                    !events
                        .events
                        .iter()
                        .any(|e| matches!(e, Event::Downloaded { .. }))
                );
            }
        }
    }
}
