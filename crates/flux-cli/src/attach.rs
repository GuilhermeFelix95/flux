//! Liga o terminal atual a um PTY do daemon. `Ctrl+]` desconecta.

use flux_protocol::tr;
use std::{
    io::{self, Read, Write},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, size};
use flux_protocol::{read_frame, write_frame};
use serde_json::{Value, json};

use flux_client::Client;

const DETACH: u8 = 0x1d;
/// Desfaz modos que o programa remoto possa ter ligado.
const RESTORE: &str =
    "\x1b[?1049l\x1b[?1l\x1b[?2004l\x1b[?1000l\x1b[?1002l\x1b[?1006l\x1b[?25h\x1b[0m\r\n";

struct RawMode;

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        print!("{RESTORE}");
        let _ = io::stdout().flush();
    }
}

pub fn attach(mut client: Client, id: &str) -> Result<()> {
    let snapshot = client.call("terminal.attach", json!({"id": id}))?;
    enable_raw_mode()?;
    let _raw = RawMode;
    let mut stdout = io::stdout();
    stdout.write_all(snapshot["ansi"].as_str().unwrap_or_default().as_bytes())?;
    stdout.flush()?;
    if !snapshot["exit_code"].is_null() {
        return Ok(());
    }

    // Uma única trava de escrita: entrada e redimensionamento não se intercalam.
    let writer = Arc::new(Mutex::new(client.stream.try_clone()?));
    let send = |writer: &Mutex<std::os::unix::net::UnixStream>, method: &str, params: Value| {
        let request = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params});
        let mut stream = writer.lock().unwrap_or_else(|e| e.into_inner());
        write_frame(&mut *stream, request.to_string().as_bytes())
    };

    let input = Arc::clone(&writer);
    let input_id = id.to_owned();
    let stream = client.stream.try_clone()?;
    thread::spawn(move || {
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = io::stdin().read(&mut buffer) {
            let bytes = &buffer[..read];
            let end = bytes.iter().position(|&b| b == DETACH);
            let data = BASE64.encode(&bytes[..end.unwrap_or(read)]);
            let params = json!({"id": input_id, "data": data});
            if send(&input, "terminal.input", params).is_err() || end.is_some() {
                break;
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });

    let resize = Arc::clone(&writer);
    let resize_id = id.to_owned();
    thread::spawn(move || {
        let mut last = (0, 0);
        loop {
            if let Ok(current @ (cols, rows)) = size()
                && current != last
            {
                last = current;
                let params = json!({"id": resize_id, "cols": cols, "rows": rows});
                if send(&resize, "terminal.resize", params).is_err() {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
    });

    while let Ok(frame) = read_frame(&mut client.stream) {
        let message: Value = serde_json::from_slice(&frame)?;
        let params = &message["params"];
        match message["method"].as_str() {
            Some("terminal.output") => {
                let Some(data) = params["data"].as_str() else {
                    bail!(tr!("saída sem dados", "output without data"));
                };
                stdout.write_all(&BASE64.decode(data)?)?;
                stdout.flush()?;
            }
            Some("terminal.state_changed") if !params["exit_code"].is_null() => break,
            _ => {}
        }
    }
    Ok(())
}
