//! The controlling terminal, behind a trait so that everything that talks to the
//! user can be tested without one.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::OFlags;
use rustix::termios::{QueueSelector, tcdrain, tcflush, tcgetwinsize};

/// Longest line accepted. Below the 4095 bytes a Linux terminal delivers, so a
/// line the kernel silently cut short is still seen as too long.
pub const MAX_LINE_BYTES: usize = 4_000;
const DEFAULT_WIDTH: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A complete line, without its newline.
    Line(String),
    /// A line over [`MAX_LINE_BYTES`], which was thrown away.
    TooLong,
    Eof,
    /// Stop was requested while waiting.
    Interrupted,
}

pub trait Terminal {
    fn write(&mut self, text: &str) -> io::Result<()>;
    /// Throws away anything typed but not yet read.
    fn discard_input(&mut self) -> io::Result<()>;
    /// Reads one line. Returns `Interrupted` soon after `stop` becomes true.
    fn read_line(&mut self, stop: &AtomicBool) -> io::Result<Input>;
    fn width(&self) -> usize {
        DEFAULT_WIDTH
    }
}

/// `/dev/tty`: the terminal of this process, whatever stdin and stdout are.
pub struct Tty {
    file: File,
}

impl Tty {
    pub fn open() -> io::Result<Tty> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlags::NOCTTY.bits().cast_signed())
            .open("/dev/tty")?;
        Ok(Tty { file })
    }
}

impl Terminal for Tty {
    fn write(&mut self, text: &str) -> io::Result<()> {
        self.file.write_all(text.as_bytes())?;
        self.file.flush()
    }

    fn discard_input(&mut self) -> io::Result<()> {
        // Wait for what we wrote to leave first, so that nothing typed before it
        // was on screen survives.
        tcdrain(&self.file)?;
        tcflush(&self.file, QueueSelector::IFlush)?;
        Ok(())
    }

    fn read_line(&mut self, stop: &AtomicBool) -> io::Result<Input> {
        read_line(&mut self.file, stop)
    }

    fn width(&self) -> usize {
        match tcgetwinsize(&self.file) {
            Ok(size) if size.ws_col > 0 => usize::from(size.ws_col),
            _ => DEFAULT_WIDTH,
        }
    }
}

/// Polls rather than blocks: signal handlers restart a blocked `read`, which
/// would leave Ctrl+C unnoticed until the user pressed Enter.
fn read_line(file: &mut File, stop: &AtomicBool) -> io::Result<Input> {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(Input::Interrupted);
        }
        let mut fds = [PollFd::new(&*file, PollFlags::IN)];
        match poll(&mut fds, Some(&tick)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(e) => return Err(e.into()),
        }
        let mut buffer = [0_u8; 256];
        // A terminal in its normal mode never returns more than one line here.
        let read = match file.read(&mut buffer) {
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        if read == 0 {
            return Ok(Input::Eof);
        }
        for &byte in buffer.iter().take(read) {
            if byte == b'\n' {
                if stop.load(Ordering::SeqCst) {
                    return Ok(Input::Interrupted);
                }
                if too_long {
                    return Ok(Input::TooLong);
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Input::Line(String::from_utf8_lossy(&line).into_owned()));
            }
            if line.len() >= MAX_LINE_BYTES {
                too_long = true;
            } else {
                line.push(byte);
            }
        }
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::VecDeque;

    /// What happened on a [`FakeTerminal`], in order.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Event {
        Wrote(String),
        Discarded,
        Read,
    }

    /// Answers reads from a script; runs out as end of file.
    #[derive(Default)]
    pub struct FakeTerminal {
        pub inputs: VecDeque<io::Result<Input>>,
        pub events: Vec<Event>,
        pub discard_fails: bool,
        pub write_fails: bool,
    }

    impl FakeTerminal {
        pub fn typing(lines: &[&str]) -> FakeTerminal {
            FakeTerminal {
                inputs: lines
                    .iter()
                    .map(|l| Ok(Input::Line((*l).to_owned())))
                    .collect(),
                ..FakeTerminal::default()
            }
        }

        pub fn output(&self) -> String {
            self.events
                .iter()
                .filter_map(|e| match e {
                    Event::Wrote(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        }

        pub fn reads(&self) -> usize {
            self.events.iter().filter(|e| **e == Event::Read).count()
        }
    }

    impl Terminal for FakeTerminal {
        fn write(&mut self, text: &str) -> io::Result<()> {
            if self.write_fails {
                return Err(io::Error::other("write failed"));
            }
            self.events.push(Event::Wrote(text.to_owned()));
            Ok(())
        }

        fn discard_input(&mut self) -> io::Result<()> {
            if self.discard_fails {
                return Err(io::Error::other("flush failed"));
            }
            self.events.push(Event::Discarded);
            Ok(())
        }

        fn read_line(&mut self, _stop: &AtomicBool) -> io::Result<Input> {
            self.events.push(Event::Read);
            self.inputs.pop_front().unwrap_or(Ok(Input::Eof))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;

    /// A pipe stands in for the terminal to check how lines are cut up.
    fn pipe(bytes: &[u8], close: bool) -> (File, Option<File>) {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut writer = File::from(OwnedFd::from(writer));
        writer.write_all(bytes).unwrap();
        (
            File::from(OwnedFd::from(reader)),
            (!close).then_some(writer),
        )
    }

    fn read(file: &mut File) -> Input {
        read_line(file, &AtomicBool::new(false)).unwrap()
    }

    fn line(text: &str) -> Input {
        Input::Line(text.to_owned())
    }

    #[test]
    fn lines_and_end_of_file() {
        let (mut file, _) = pipe(b"yes\r\n", true);
        assert_eq!(read(&mut file), line("yes"));
        assert_eq!(read(&mut file), Input::Eof);
    }

    #[test]
    fn an_unfinished_line_does_not_count() {
        let (mut file, _) = pipe(b"y", true);
        assert_eq!(read(&mut file), Input::Eof);
    }

    #[test]
    fn overlong_lines_are_discarded_whole() {
        let mut bytes = vec![b'y'; MAX_LINE_BYTES + 1];
        bytes.push(b'\n');
        let (mut file, _) = pipe(&bytes, true);
        assert_eq!(read(&mut file), Input::TooLong);
        assert_eq!(read(&mut file), Input::Eof);

        let mut bytes = vec![b'y'; MAX_LINE_BYTES];
        bytes.push(b'\n');
        let (mut file, _) = pipe(&bytes, true);
        assert_eq!(read(&mut file), line(&"y".repeat(MAX_LINE_BYTES)));
    }

    #[test]
    fn stop_interrupts_a_waiting_read() {
        let (mut file, _writer) = pipe(b"", false);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let setter = {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(250));
                stop.store(true, Ordering::SeqCst);
            })
        };
        assert_eq!(read_line(&mut file, &stop).unwrap(), Input::Interrupted);
        setter.join().unwrap();
    }

    #[test]
    fn flushing_something_that_is_not_a_terminal_fails() {
        let (file, _writer) = pipe(b"y\n", false);
        assert!(Tty { file }.discard_input().is_err());
    }
}
