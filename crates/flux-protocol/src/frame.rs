//! `u32` big-endian com o tamanho, seguido do JSON-RPC em UTF-8.

use std::io::{self, Read, Write};

pub const MAX_FRAME: usize = 16 * 1024 * 1024;

fn too_big() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "frame maior que 16 MiB")
}

pub fn write_frame(out: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME {
        return Err(too_big());
    }
    out.write_all(&(payload.len() as u32).to_be_bytes())?;
    out.write_all(payload)?;
    out.flush()
}

pub fn read_frame(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(too_big());
    }
    let mut payload = vec![0; len];
    input.read_exact(&mut payload)?;
    Ok(payload)
}
