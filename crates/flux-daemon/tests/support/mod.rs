use std::{
    io,
    os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Child, Command},
    time::Duration,
};

/// Para testes de RPC iniciados pelo usuário, usa o canal realmente autenticado.
pub fn spawn_with_ui(command: &mut Command) -> (Child, UnixStream) {
    let (ui, daemon) = UnixStream::pair().unwrap();
    let fd = daemon.as_raw_fd();
    command.args(["--ui-fd", &fd.to_string()]);
    // Só altera CLOEXEC no filho; outros testes não herdam o descritor.
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().unwrap();
    ui.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    (child, ui)
}
