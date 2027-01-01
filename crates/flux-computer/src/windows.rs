//! Windows: GDI para ver a tela, SendInput para agir e UI Automation para os elementos.

use std::{
    io::Cursor,
    mem::size_of,
    ptr::null_mut,
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use image::{ImageFormat, RgbImage};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC,
        SRCCOPY, SelectObject,
    },
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::{
            EnumWindows, GetForegroundWindow, GetMessageW, GetSystemMetrics, IsWindowVisible, MSG,
            SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            SetCursorPos, WM_HOTKEY,
        },
    },
};
use windows_sys::core::BOOL;

use crate::{Button, Key, Monitor, View, uia::Automation};

/// Pixels de rolagem que valem um "clique" da roda (o mesmo passo usado no Linux).
const NOTCH: f64 = 40.0;

/// Registra o atalho de parada e chama `pressed` a cada toque.
pub async fn on_stop_shortcut(pressed: impl Fn()) -> Result<()> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // O atalho e a fila de mensagens pertencem à thread que o registrou.
        let registered = unsafe {
            RegisterHotKey(null_mut(), 1, MOD_CONTROL | MOD_ALT, u32::from(VK_ESCAPE)) != 0
        };
        if !registered || sender.send(()).is_err() {
            return;
        }
        let mut message: MSG = unsafe { std::mem::zeroed() };
        while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
            if message.message == WM_HOTKEY && sender.send(()).is_err() {
                break;
            }
        }
    });
    // O primeiro aviso confirma o registro.
    let mut registered = false;
    loop {
        match receiver.try_recv() {
            Ok(()) if registered => pressed(),
            Ok(()) => registered = true,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                async_io::Timer::after(Duration::from_millis(100)).await;
            }
            Err(_) => anyhow::bail!("o sistema recusou o atalho de parada"),
        }
    }
}

pub struct Desktop {
    pub(crate) view: Option<View>,
    pub(crate) opened: std::collections::HashSet<String>,
    automation: Option<Automation>,
    /// Modificadores apertados: com eles, letras viram atalho e não texto.
    modifiers: AtomicU8,
}

impl Desktop {
    pub async fn open(_token: Option<&str>) -> Result<(Self, Option<String>)> {
        // Sem isto o Windows devolve coordenadas reduzidas em telas com escala.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let desktop = Self {
            view: None,
            opened: Default::default(),
            automation: None,
            modifiers: AtomicU8::new(0),
        };
        Ok((desktop, None))
    }

    /// A área de trabalho inteira, incluindo todos os monitores.
    pub fn monitors(&self) -> Vec<Monitor> {
        let metric = |index| unsafe { GetSystemMetrics(index) };
        vec![Monitor {
            x: metric(SM_XVIRTUALSCREEN),
            y: metric(SM_YVIRTUALSCREEN),
            width: metric(SM_CXVIRTUALSCREEN),
            height: metric(SM_CYVIRTUALSCREEN),
        }]
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let area = self.monitors().remove(0);
        let pixels = capture(&area)?;
        let mut png = Cursor::new(Vec::new());
        RgbImage::from_raw(area.width as u32, area.height as u32, pixels)
            .context("captura incompleta")?
            .write_to(&mut png, ImageFormat::Png)?;
        Ok(png.into_inner())
    }

    pub async fn move_to(&self, x: f64, y: f64) -> Result<()> {
        let moved = unsafe { SetCursorPos(x.round() as i32, y.round() as i32) };
        ensure!(moved != 0, "o Windows não deixou mover o mouse");
        Ok(())
    }

    pub async fn button(&self, button: Button, pressed: bool) -> Result<()> {
        let flags = match (button, pressed) {
            (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (Button::Left, false) => MOUSEEVENTF_LEFTUP,
            (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
            (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        };
        mouse(flags, 0)
    }

    pub async fn scroll(&self, dx: f64, dy: f64) -> Result<()> {
        // No Windows, roda positiva sobe.
        if dy != 0.0 {
            mouse(MOUSEEVENTF_WHEEL, (-dy / NOTCH * 120.0) as i32)?;
        }
        if dx != 0.0 {
            mouse(MOUSEEVENTF_HWHEEL, (dx / NOTCH * 120.0) as i32)?;
        }
        Ok(())
    }

    pub async fn key(&self, key: Key, pressed: bool) -> Result<()> {
        let up = if pressed { 0 } else { KEYEVENTF_KEYUP };
        if let Some(code) = virtual_key(key.0) {
            if matches!(code, VK_LCONTROL | VK_LSHIFT | VK_LMENU | VK_LWIN) {
                if pressed {
                    self.modifiers.fetch_add(1, Ordering::SeqCst);
                } else {
                    let _ = self
                        .modifiers
                        .try_update(Ordering::SeqCst, Ordering::SeqCst, |held| {
                            held.checked_sub(1)
                        });
                }
            }
            return keyboard(code, 0, up);
        }
        let c = character(key.0).context("tecla sem equivalente no Windows")?;
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        if self.modifiers.load(Ordering::SeqCst) > 0 && units.len() == 1 {
            let scan = unsafe { VkKeyScanW(units[0]) };
            ensure!(
                scan != -1,
                "o atalho usa uma tecla que este teclado não tem"
            );
            return keyboard((scan & 0xff) as u16, 0, up);
        }
        for unit in units.iter() {
            keyboard(0, *unit, up | KEYEVENTF_UNICODE)?;
        }
        Ok(())
    }

    pub async fn elements(&mut self) -> Result<String> {
        if self.automation.is_none() {
            self.automation = Some(Automation::start()?);
        }
        self.automation
            .as_ref()
            .context("sem acessibilidade")?
            .list()
    }

    /// Janelas visíveis. O nome do app fica vazio: no Windows ele não decide nada.
    pub async fn windows(&mut self) -> Vec<(String, String)> {
        unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
            // SAFETY: `found` é o vetor vivo que `EnumWindows` recebeu abaixo.
            let found = unsafe { &mut *(found as *mut Vec<(String, String)>) };
            if unsafe { IsWindowVisible(window) } != 0 {
                found.push((String::new(), handle(window)));
            }
            1
        }
        let mut found = Vec::new();
        unsafe { EnumWindows(Some(collect), &raw mut found as LPARAM) };
        found
    }

    pub fn front_window(&self) -> Option<String> {
        let window = unsafe { GetForegroundWindow() };
        (!window.is_null()).then(|| handle(window))
    }

    pub async fn press(&self, element: usize) -> Result<()> {
        self.listed()?.press(element)
    }

    pub async fn set_text(&self, element: usize, text: &str) -> Result<()> {
        self.listed()?.set_text(element, text)
    }

    fn listed(&self) -> Result<&Automation> {
        self.automation.as_ref().context("liste os elementos antes")
    }

    pub async fn close(self) -> Result<()> {
        Ok(())
    }
}

fn handle(window: HWND) -> String {
    format!("{window:p}")
}

/// Os keysyms de teclas sem caractere e os modificadores.
fn virtual_key(keysym: i32) -> Option<VIRTUAL_KEY> {
    Some(match keysym {
        0xffe3 => VK_LCONTROL,
        0xffe1 => VK_LSHIFT,
        0xffe9 => VK_LMENU,
        0xffeb => VK_LWIN,
        0xff0d => VK_RETURN,
        0xff09 => VK_TAB,
        0xff1b => VK_ESCAPE,
        0xff08 => VK_BACK,
        0xffff => VK_DELETE,
        0xff52 => VK_UP,
        0xff54 => VK_DOWN,
        0xff51 => VK_LEFT,
        0xff53 => VK_RIGHT,
        0xff50 => VK_HOME,
        0xff57 => VK_END,
        0xff55 => VK_PRIOR,
        0xff56 => VK_NEXT,
        0xffbe..=0xffc9 => VK_F1 + (keysym - 0xffbe) as u16,
        _ => return None,
    })
}

fn character(keysym: i32) -> Option<char> {
    char::from_u32(match keysym {
        0x0100_0000.. => keysym - 0x0100_0000,
        _ => keysym,
    } as u32)
}

fn mouse(flags: u32, data: i32) -> Result<()> {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

fn keyboard(code: u16, unit: u16, flags: u32) -> Result<()> {
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

fn send(input: INPUT) -> Result<()> {
    let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    // Janelas de administrador recusam entrada de um processo comum.
    ensure!(
        sent == 1,
        "o Windows bloqueou a entrada (janela de administrador?)"
    );
    Ok(())
}

/// Pixels RGB do retângulo, de cima para baixo.
fn capture(area: &Monitor) -> Result<Vec<u8>> {
    let (width, height) = (area.width, area.height);
    ensure!(width > 0 && height > 0, "nenhuma tela disponível");
    unsafe {
        let screen = GetDC(null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap);
        let copied = BitBlt(
            memory,
            0,
            0,
            width,
            height,
            screen,
            area.x,
            area.y,
            SRCCOPY | CAPTUREBLT,
        );
        SelectObject(memory, previous);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            bgra.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        );
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        ensure!(
            copied != 0 && lines == height,
            "o Windows não deixou capturar a tela"
        );
        Ok(bgra
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0]])
            .collect())
    }
}
