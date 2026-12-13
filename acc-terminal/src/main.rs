//! Alpha Command Center (ACC) terminal — standalone host-side terminal.
//!
//! Connects to QEMU's serial port exposed over TCP and provides a simple
//! text terminal: type a command, press Enter, see the kernel's reply.
//! No PowerShell; a small self-contained binary named `acc`.
//!
//! Usage: acc [host:port]   (default 127.0.0.1:1235)
//!
//! Start QEMU with: -serial tcp:127.0.0.1:1235,server

use std::io::{self, Read, Write};
use std::net::TcpStream;

fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:1235".to_string());

    let mut stream = match TcpStream::connect(&addr) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("acc: cannot connect to {} ({})", addr, e);
            eprintln!("acc: start QEMU with -serial tcp:127.0.0.1:1235,server");
            std::process::exit(1);
        }
    };

    // Spawn a reader thread that prints everything the kernel sends.
    let mut reader = stream.try_clone().expect("clone stream");
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = io::stdout().write_all(&buf[..n]);
                    let _ = io::stdout().flush();
                }
                Err(_) => break,
            }
        }
    });

    println!("[alpha command center terminal — connected to {}]", addr);
    println!("[type 'help' for ACC commands; Ctrl+C to quit]");

    // Optional startup delay: ACC_DELAY_MS lets scripted/test runs wait for
    // the kernel to finish booting before sending the first command.
    if let Ok(ms) = std::env::var("ACC_DELAY_MS") {
        if let Ok(n) = ms.parse::<u64>() {
            std::thread::sleep(std::time::Duration::from_millis(n));
        }
    }

    // Main thread: read user input lines and forward to the kernel.
    let stdin = io::stdin();
    let mut line = String::new();
    loop {
        line.clear();
        match stdin.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if stream.write_all(line.as_bytes()).is_err() {
                    eprintln!("acc: connection lost");
                    break;
                }
                let _ = stream.flush();
            }
            Err(e) => {
                eprintln!("acc: input error: {}", e);
                break;
            }
        }
    }
}
