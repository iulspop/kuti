use crate::Result;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::thread;

pub fn with_input(command: &mut Command, input: &[u8]) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("could not open command stdin")?;
    let (output, written) = thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (output, writer.join().expect("stdin writer panicked"))
    });
    let output = output?;
    if output.status.success() {
        written?;
    }
    Ok(output)
}

pub fn show_diagnostics(output: &Output) {
    show_log(&output.stdout);
    show_log(&output.stderr);
}

pub fn show_log(bytes: &[u8]) {
    let log = String::from_utf8_lossy(bytes);
    if !log.trim().is_empty() {
        eprintln!("{}", log.trim_end());
    }
}
