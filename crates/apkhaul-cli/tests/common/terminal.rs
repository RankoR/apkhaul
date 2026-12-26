//! A pseudo terminal, to see what a person would see.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, ExitStatus};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::{Duration, Instant};

use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};

/// Comes after everything that a program shows. Closing the terminal instead could wait for a reader or
/// lose the output.
const END: &[u8] = b"[end]";

pub struct Terminal {
    /// The side of the person.
    keyboard: File,
    /// The side of the program.
    pub program: File,
    shown: JoinHandle<Vec<u8>>,
}

impl Terminal {
    pub fn open() -> Self {
        let user = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&user).unwrap();
        unlockpt(&user).unwrap();
        let name = ptsname(&user, Vec::new()).unwrap();
        let program = OpenOptions::new()
            .read(true)
            .write(true)
            .open(OsStr::from_bytes(name.as_bytes()))
            .unwrap();
        let size = Winsize {
            ws_row: 24,
            ws_col: 200,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&program, size).unwrap();
        let keyboard = File::from(user);
        let mut screen = keyboard.try_clone().unwrap();
        // A program waits if nobody reads what it shows.
        let shown = spawn(move || {
            let mut shown = Vec::new();
            while !shown.ends_with(END) {
                let mut buffer = [0; 1024];
                let len = screen.read(&mut buffer).unwrap();
                shown.extend(&buffer[..len]);
            }
            shown.truncate(shown.len() - END.len());
            shown
        });
        Self {
            keyboard,
            program,
            shown,
        }
    }

    /// Whether the terminal shows what is typed.
    pub fn has_echo(&self) -> bool {
        let modes = tcgetattr(&self.program).unwrap().local_modes;
        modes.contains(LocalModes::ECHO)
    }

    /// Waits until the program asks for something secret.
    pub fn wait_for_question(&self) {
        wait_until("it asks", || !self.has_echo());
    }

    pub fn write(&mut self, text: &str) {
        self.keyboard.write_all(text.as_bytes()).unwrap();
    }

    /// Everything that was shown, in the order in which it was written.
    pub fn close(mut self) -> String {
        self.program.write_all(END).unwrap();
        String::from_utf8(self.shown.join().unwrap()).unwrap()
    }

    /// Runs a program that shows both of its outputs here.
    pub fn run(self, mut command: Command) -> (ExitStatus, String) {
        let status = command
            .env("TERM", "xterm")
            .stdout(self.program.try_clone().unwrap())
            .stderr(self.program.try_clone().unwrap())
            .status();
        // The command keeps its side of the terminal open.
        drop(command);
        (status.unwrap(), self.close())
    }
}

pub fn wait_until(what: &str, mut is_so: impl FnMut() -> bool) {
    let start = Instant::now();
    while !is_so() {
        let is_in_time = start.elapsed() < Duration::from_secs(30);
        assert!(is_in_time, "waited too long until {what}");
        sleep(Duration::from_millis(5));
    }
}

/// The lines that are visible in the end.
pub fn screen(shown: &str) -> Vec<String> {
    let mut lines = vec![Vec::new()];
    let (mut row, mut column) = (0_usize, 0_usize);
    let mut chars = shown.chars();
    while let Some(char) = chars.next() {
        match char {
            '\r' => column = 0,
            '\n' => {
                row += 1;
                if row == lines.len() {
                    lines.push(Vec::new());
                }
            }
            '\u{1b}' => {
                assert_eq!(chars.next(), Some('['), "{shown:?}");
                // The only sequence that a single line needs.
                assert_eq!(chars.next(), Some('2'), "{shown:?}");
                assert_eq!(chars.next(), Some('K'), "{shown:?}");
                lines[row].clear();
            }
            char => {
                let line = &mut lines[row];
                line.resize(line.len().max(column + 1), ' ');
                line[column] = char;
                column += 1;
            }
        }
    }
    let lines = lines.iter().map(|line| line.iter().collect::<String>());
    lines.map(|line| line.trim_end().to_owned()).collect()
}
