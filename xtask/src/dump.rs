//! Replays one captured direction of a control connection and prints its frames.

use std::io::Write;
use std::net::TcpListener;

use avconduit_relay::session::{Connection, Limits};

/// Reads a file of hexadecimal payloads, one packet per line, as a capture tool writes
/// them.
fn read_hex(path: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(path)?;
    let mut bytes = Vec::new();

    for line in text.lines() {
        let line = line.trim();

        if line.is_empty() || !line.chars().all(|c| c.is_ascii_hexdigit()) || line.len() % 2 != 0 {
            continue;
        }

        for pair in line.as_bytes().chunks(2) {
            let hex = std::str::from_utf8(pair)?;
            bytes.push(u8::from_str_radix(hex, 16)?);
        }
    }

    Ok(bytes)
}

/// Replays the bytes through a loopback socket so the same reader the library uses
/// decodes them.
fn replay(bytes: Vec<u8>) -> Result<(), Box<dyn std::error::Error>> {
    // A capture can start in the middle of a frame; begin at the first plausible
    // container header so the reader is aligned.
    let bytes = match bytes.windows(4).position(|w| {
        let kind = u16::from_le_bytes([w[0], w[1]]) & 0x7fff;
        let version = u16::from_le_bytes([w[2], w[3]]);

        matches!(kind, 1 | 3 | 5 | 7) && version <= 2
    }) {
        Some(offset) => {
            println!("skipping {offset} byte(s) to the first frame");
            bytes[offset..].to_vec()
        }
        None => bytes,
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let length = bytes.len();

    let feeder = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(&bytes);
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    let stream = std::net::TcpStream::connect(address)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
    let mut connection = Connection::new(stream, Limits::DEFAULT)?;
    println!("replaying {length} bytes");

    let mut count = 0;

    loop {
        match connection.read_frame() {
            Ok(Some(frame)) => {
                count += 1;
                let extension = String::from_utf8_lossy(&frame.extension);
                let payload = String::from_utf8_lossy(&frame.payload);
                println!(
                    "[{count}] kind={:?} version={} ext={:?}",
                    frame.kind, frame.version, extension
                );
                println!("     text={:?}", payload.trim_end_matches('\0'));
            }
            Ok(None) => break,
            Err(error) => {
                println!("stopped: {error}");
                break;
            }
        }
    }

    let _ = feeder.join();
    println!("{count} frame(s)");

    Ok(())
}

pub fn main() {
    let path = std::env::args().nth(2).unwrap_or_else(|| {
        eprintln!("usage: dump-frames <hex-payloads-file>");
        std::process::exit(2);
    });

    let result = read_hex(&path).and_then(replay);

    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }

    // Nothing follows: the replayed connection ends when the file does.
}
