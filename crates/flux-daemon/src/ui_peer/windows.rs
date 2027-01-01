//! No Windows não há descritor herdado: o app é reconhecido pelo processo dono da conexão.

use std::{collections::HashMap, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
    },
    Networking::WinSock::AF_INET,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
};

/// PID do cliente, achado pela tabela de conexões TCP do sistema.
pub(crate) fn peer_pid(stream: &tokio::net::TcpStream) -> Option<i32> {
    let client = stream.peer_addr().ok()?.port();
    let server = stream.local_addr().ok()?.port();
    let mut size = 0u32;
    // SAFETY: primeira chamada só informa o tamanho necessário.
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET.into(),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    // Folga para conexões abertas entre as duas chamadas; `u32` garante o alinhamento.
    let mut buffer = vec![0u32; size as usize / 4 + 1024];
    size = (buffer.len() * 4) as u32;
    // SAFETY: `buffer` tem `size` bytes.
    let status = unsafe {
        GetExtendedTcpTable(
            buffer.as_mut_ptr().cast(),
            &mut size,
            0,
            AF_INET.into(),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    if status != 0 {
        return None;
    }
    let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    // SAFETY: o sistema preencheu `dwNumEntries` linhas contíguas a partir de `table`.
    let rows: &[MIB_TCPROW_OWNER_PID] = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).table).cast(),
            (*table).dwNumEntries as usize,
        )
    };
    // A porta vem em ordem de rede nos 16 bits baixos.
    let port = |raw: u32| u16::from_be(raw as u16);
    rows.iter()
        .find(|row| port(row.dwLocalPort) == client && port(row.dwRemotePort) == server)
        .and_then(|row| i32::try_from(row.dwOwningPid).ok())
}

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: o handle é fechado antes de sair; o buffer tem o tamanho informado.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| OsString::from_wide(&buffer[..len as usize]).into())
    }
}

/// `true` só se `pid` é o `flux-app.exe` ao lado do daemon e não descende dele.
pub(crate) fn is_installed_app(pid: i32) -> bool {
    let Ok(daemon) = std::env::current_exe() else {
        return false;
    };
    let app = daemon.with_file_name("flux-app.exe");
    let Some(exe) = u32::try_from(pid).ok().and_then(image_path) else {
        return false;
    };
    let same = exe.canonicalize().ok().zip(app.canonicalize().ok());
    // O app inicia o daemon, então o descendente proibido é o contrário: app filho do daemon.
    same.is_some_and(|(exe, app)| exe == app) && !descends_from(pid, std::process::id() as i32)
}

fn parents() -> Option<HashMap<u32, u32>> {
    // SAFETY: o snapshot é fechado antes de sair e `entry` tem `dwSize` preenchido.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut map = HashMap::new();
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more != 0 {
            map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        Some(map)
    }
}

/// Na dúvida conta como descendente. Pai que já saiu encerra a cadeia.
pub(crate) fn descends_from(pid: i32, ancestor: i32) -> bool {
    let (Some(parents), Ok(mut pid), Ok(ancestor)) =
        (parents(), u32::try_from(pid), u32::try_from(ancestor))
    else {
        return true;
    };
    // O limite evita ciclo quando o Windows reaproveita um PID.
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        match parents.get(&pid) {
            Some(&parent) if parent != 0 && parent != pid => pid = parent,
            _ => return false,
        }
    }
    true
}
