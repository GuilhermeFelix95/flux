//! Transporte local entre o daemon e os clientes.
//!
//! No Unix é um socket de domínio. No Windows é TCP só em `127.0.0.1`: o arquivo do
//! "socket", dentro do perfil do usuário, guarda a porta e um segredo que todo cliente
//! envia antes do primeiro quadro.

#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Stream;

#[cfg(unix)]
pub fn connect(path: &std::path::Path) -> std::io::Result<Stream> {
    Stream::connect(path)
}

#[cfg(windows)]
pub use windows::{SECRET_LEN, Stream, bind, connect};

#[cfg(any(windows, test))]
mod windows {
    use std::{
        fs,
        io::{self, Write},
        net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
        path::Path,
        time::Duration,
    };

    pub type Stream = TcpStream;
    pub const SECRET_LEN: usize = 32;

    pub fn connect(path: &Path) -> io::Result<Stream> {
        // Sem daemon segurando o lock, a porta gravada é sobra: outro programa pode tê-la.
        let lock = path.with_file_name("flux-daemon.lock");
        let held = fs::File::open(&lock).is_ok_and(|file| file.try_lock_shared().is_err());
        if !held {
            return Err(io::ErrorKind::NotFound.into());
        }
        let bytes = fs::read(path)?;
        if bytes.len() != 2 + SECRET_LEN {
            return Err(io::ErrorKind::NotFound.into());
        }
        let port = u16::from_be_bytes([bytes[0], bytes[1]]);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))?;
        stream.set_nodelay(true)?;
        stream.write_all(&bytes[2..])?;
        Ok(stream)
    }

    /// Abre a porta e publica porta e segredo no arquivo `path`.
    pub fn bind(path: &Path) -> io::Result<(TcpListener, [u8; SECRET_LEN])> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let mut secret = [0u8; SECRET_LEN];
        getrandom::fill(&mut secret).map_err(|error| io::Error::other(error.to_string()))?;
        let mut bytes = listener.local_addr()?.port().to_be_bytes().to_vec();
        bytes.extend_from_slice(&secret);
        let temp = path.with_extension("tmp");
        fs::write(&temp, bytes)?;
        fs::rename(&temp, path)?;
        Ok((listener, secret))
    }
}

#[cfg(test)]
mod tests {
    use super::windows::{bind, connect};
    use std::io::{ErrorKind, Read};

    #[test]
    fn client_needs_a_live_daemon_and_sends_its_secret() {
        let dir = std::env::temp_dir().join(format!("flux-ipc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("daemon.sock");
        let (listener, secret) = bind(&socket).unwrap();

        // Sem daemon segurando o lock, o arquivo é tratado como sobra.
        assert_eq!(connect(&socket).unwrap_err().kind(), ErrorKind::NotFound);

        let lock = std::fs::File::create(dir.join("flux-daemon.lock")).unwrap();
        lock.try_lock().unwrap();
        let _client = connect(&socket).unwrap();
        let mut received = [0; super::windows::SECRET_LEN];
        listener
            .accept()
            .unwrap()
            .0
            .read_exact(&mut received)
            .unwrap();
        assert_eq!(received, secret);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
