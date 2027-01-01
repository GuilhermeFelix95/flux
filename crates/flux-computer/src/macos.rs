//! macOS: `screencapture` para ver a tela, CGEvent para agir e a Acessibilidade para os
//! elementos. O sistema exige duas permissões; as duas são pedidas juntas no primeiro uso.

use std::{
    collections::{HashSet, VecDeque},
    ffi::c_void,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use core_foundation::{
    array::CFArray,
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::CFDictionary,
    number::CFNumber,
    string::{CFString, CFStringRef},
};

use crate::{Button, Key, Monitor, View, parse_chord};

/// Chamado num processo novo: o macOS não atualiza a resposta para um processo já aberto.
pub const SCREEN_CHECK_FLAG: &str = "--screen-permission";

const MAX_NODES: usize = 1500;
const MAX_ELEMENTS: usize = 200;
const MAX_TEXTS: usize = 60;
const MAX_VALUE: usize = 600;

const SHIFT: u64 = 0x2_0000;
const CONTROL: u64 = 0x4_0000;
const OPTION: u64 = 0x8_0000;
const COMMAND: u64 = 0x10_0000;

const ESCAPE: u16 = 53;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    origin: Point,
    size: Point,
}

type Ref = *const c_void;
type TapCallback = unsafe extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGGetActiveDisplayList(max: u32, ids: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> Rect;
    fn CGEventCreateMouseEvent(source: Ref, kind: u32, at: Point, button: u32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, code: u16, down: bool) -> Ref;
    fn CGEventCreateScrollWheelEvent2(
        source: Ref,
        units: u32,
        wheels: u32,
        first: i32,
        second: i32,
        third: i32,
    ) -> Ref;
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, text: *const u16);
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventGetFlags(event: Ref) -> u64;
    fn CGEventSetIntegerValueField(event: Ref, field: u32, value: i64);
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventPost(tap: u32, event: Ref);
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: TapCallback,
        data: *mut c_void,
    ) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> Ref;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopCommonModes: CFStringRef;
    fn CFRelease(object: Ref);
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: CFStringRef);
    fn CFRunLoopRun();
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> u8;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, name: CFStringRef, value: *mut Ref) -> i32;
    fn AXUIElementCopyActionNames(element: Ref, names: *mut Ref) -> i32;
    fn AXUIElementIsAttributeSettable(element: Ref, name: CFStringRef, settable: *mut u8) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, name: CFStringRef, value: Ref) -> i32;
    fn AXUIElementPerformAction(element: Ref, action: CFStringRef) -> i32;
    fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
}

/// Um objeto de acessibilidade, liberado ao ser descartado.
struct Element(CFType);

// SAFETY: um AXUIElement é só o endereço de um objeto de outro processo; a API dele pode ser
// chamada de qualquer thread, e o `Desktop` é usado por uma tarefa de cada vez.
unsafe impl Send for Element {}
unsafe impl Sync for Element {}

impl Element {
    /// Assume a posse de uma referência recebida de uma função `Create` ou `Copy`.
    fn own(object: Ref) -> Option<Self> {
        (!object.is_null()).then(|| Self(unsafe { CFType::wrap_under_create_rule(object) }))
    }

    fn raw(&self) -> Ref {
        self.0.as_CFTypeRef()
    }

    fn attribute(&self, name: &str) -> Option<Element> {
        let name = CFString::new(name);
        let mut value = null();
        let error = unsafe {
            AXUIElementCopyAttributeValue(self.raw(), name.as_concrete_TypeRef(), &mut value)
        };
        (error == 0).then(|| Self::own(value)).flatten()
    }

    fn text(&self, name: &str) -> Option<String> {
        let value = self.attribute(name)?.0;
        if let Some(text) = value.downcast::<CFString>() {
            return Some(text.to_string());
        }
        value
            .downcast::<CFNumber>()
            .and_then(|number| number.to_i64())
            .map(|number| number.to_string())
    }

    fn list(&self, name: &str) -> Vec<Element> {
        self.attribute(name)
            .filter(|value| value.0.instance_of::<CFArray>())
            .map(|value| items(value.raw()))
            .unwrap_or_default()
    }

    fn actions(&self) -> Vec<String> {
        let mut names = null();
        if unsafe { AXUIElementCopyActionNames(self.raw(), &mut names) } != 0 {
            return Vec::new();
        }
        let Some(names) = Element::own(names) else {
            return Vec::new();
        };
        items(names.raw())
            .iter()
            .filter_map(|name| name.0.downcast::<CFString>())
            .map(|name| name.to_string())
            .collect()
    }

    fn settable(&self, name: &str) -> bool {
        let name = CFString::new(name);
        let mut settable = 0;
        let error = unsafe {
            AXUIElementIsAttributeSettable(self.raw(), name.as_concrete_TypeRef(), &mut settable)
        };
        error == 0 && settable != 0
    }

    fn set(&self, name: &str, value: &CFType) -> bool {
        let name = CFString::new(name);
        let error = unsafe {
            AXUIElementSetAttributeValue(
                self.raw(),
                name.as_concrete_TypeRef(),
                value.as_CFTypeRef(),
            )
        };
        error == 0
    }

    fn perform(&self, action: &str) -> bool {
        let action = CFString::new(action);
        unsafe { AXUIElementPerformAction(self.raw(), action.as_concrete_TypeRef()) == 0 }
    }

    fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        (unsafe { AXUIElementGetPid(self.raw(), &mut pid) } == 0).then_some(pid)
    }
}

/// Os itens de um CFArray, cada um com a própria referência.
fn items(array: Ref) -> Vec<Element> {
    let array: CFArray<*const c_void> = unsafe { CFArray::wrap_under_get_rule(array as *const _) };
    array
        .iter()
        .filter(|item| !item.is_null())
        .map(|item| Element(unsafe { CFType::wrap_under_get_rule(*item) }))
        .collect()
}

struct Window {
    id: String,
    pid: i32,
    app: String,
}

/// Janelas comuns (sem menus, Dock ou o botão de parar), da frente para o fundo.
fn window_list(on_screen: bool) -> Vec<Window> {
    const ON_SCREEN: u32 = 1;
    const NO_DESKTOP: u32 = 16;
    let options = NO_DESKTOP | if on_screen { ON_SCREEN } else { 0 };
    let Some(list) = Element::own(unsafe { CGWindowListCopyWindowInfo(options, 0) }) else {
        return Vec::new();
    };
    items(list.raw())
        .iter()
        .filter_map(|entry| {
            let entry: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(entry.raw() as *const _) };
            let number = |key: &str| {
                entry
                    .find(CFString::new(key))
                    .and_then(|value| value.downcast::<CFNumber>())
                    .and_then(|value| value.to_i64())
            };
            (number("kCGWindowLayer")? == 0).then_some(())?;
            Some(Window {
                id: number("kCGWindowNumber")?.to_string(),
                pid: i32::try_from(number("kCGWindowOwnerPID")?).ok()?,
                app: entry
                    .find(CFString::new("kCGWindowOwnerName"))
                    .and_then(|value| value.downcast::<CFString>())
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// O app em primeiro plano e a janela dele que está em foco.
fn focused() -> Option<(Element, i32)> {
    let system = Element::own(unsafe { AXUIElementCreateSystemWide() })?;
    // Um app travado não pode prender a ação.
    unsafe { AXUIElementSetMessagingTimeout(system.raw(), 2.0) };
    let app = match system.attribute("AXFocusedApplication") {
        Some(app) => app,
        None => {
            let pid = window_list(true).first()?.pid;
            Element::own(unsafe { AXUIElementCreateApplication(pid) })?
        }
    };
    let pid = app.pid()?;
    Some((app, pid))
}

/// Se o processo atual já pode gravar a tela.
pub fn screen_allowed() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

fn screen_allowed_now() -> bool {
    screen_allowed()
        || std::env::current_exe()
            .and_then(|exe| {
                std::process::Command::new(exe)
                    .arg(SCREEN_CHECK_FLAG)
                    .status()
            })
            .is_ok_and(|status| status.success())
}

/// Pede o que faltar, abre os Ajustes no lugar certo e explica o que fazer.
fn permissions() -> Result<()> {
    let prompt = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options = CFDictionary::from_CFType_pairs(&[(
        prompt.as_CFType(),
        CFBoolean::true_value().as_CFType(),
    )]);
    let control =
        unsafe { AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef() as Ref) } != 0;
    let screen = screen_allowed_now();
    if !screen {
        unsafe { CGRequestScreenCaptureAccess() };
    }
    if control && screen {
        return Ok(());
    }
    let (pane, name) = if control {
        ("Privacy_ScreenCapture", "Gravação de Tela")
    } else {
        ("Privacy_Accessibility", "Acessibilidade")
    };
    let _ = std::process::Command::new("open")
        .arg(format!(
            "x-apple.systempreferences:com.apple.preference.security?{pane}"
        ))
        .status();
    let missing = match (control, screen) {
        (false, false) => "Acessibilidade e em Gravação de Tela",
        _ => name,
    };
    bail!(
        "o macOS ainda não liberou o controle. Diga ao usuário: em Ajustes do Sistema > \
         Privacidade e Segurança (já abri para você), ligue o Flux em {missing} e mande a \
         mensagem de novo. Se o Flux já aparece ligado e o aviso continuar, remova-o da lista \
         e adicione de novo (acontece depois de atualizar)."
    )
}

/// Registra o atalho de parada e chama `pressed` a cada toque.
pub async fn on_stop_shortcut(pressed: impl Fn()) -> Result<()> {
    static TAP: AtomicU64 = AtomicU64::new(0);
    static PRESSED: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn watch(_: Ref, kind: u32, event: Ref, _: *mut c_void) -> Ref {
        // O sistema desliga a escuta se achar que ela demorou; religa.
        if kind >= 0xffff_fffe {
            unsafe { CGEventTapEnable(TAP.load(Ordering::SeqCst) as usize as Ref, true) };
        } else {
            const KEYCODE: u32 = 9;
            let flags = unsafe { CGEventGetFlags(event) };
            if unsafe { CGEventGetIntegerValueField(event, KEYCODE) } == i64::from(ESCAPE)
                && flags & (CONTROL | OPTION) == CONTROL | OPTION
            {
                PRESSED.store(true, Ordering::SeqCst);
            }
        }
        event
    }

    std::thread::spawn(|| {
        const KEY_DOWN: u64 = 1 << 10;
        // A escuta só nasce depois que a Acessibilidade é liberada.
        let tap = loop {
            let tap = unsafe { CGEventTapCreate(1, 0, 0, KEY_DOWN, watch, null_mut()) };
            if !tap.is_null() {
                break tap;
            }
            std::thread::sleep(Duration::from_secs(2));
        };
        TAP.store(tap as usize as u64, Ordering::SeqCst);
        unsafe {
            let source = CFMachPortCreateRunLoopSource(null(), tap, 0);
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
            CFRunLoopRun();
        }
    });
    loop {
        if PRESSED.swap(false, Ordering::SeqCst) {
            pressed();
        }
        async_io::Timer::after(Duration::from_millis(100)).await;
    }
}

#[derive(Default)]
struct Pointer {
    at: Point,
    held: Option<Button>,
    /// Último aperto, para o sistema reconhecer cliques duplos.
    last: Option<(std::time::Instant, Point)>,
    clicks: i64,
}

#[derive(Default)]
pub struct Desktop {
    pub(crate) view: Option<View>,
    pub(crate) opened: HashSet<String>,
    /// Janelas de apps que estavam fechados antes: ao fechá-las, o app sai junto.
    pub(crate) launched: HashSet<String>,
    found: Vec<Element>,
    pointer: Mutex<Pointer>,
    modifiers: AtomicU64,
}

impl Desktop {
    pub async fn open(_token: Option<&str>) -> Result<(Self, Option<String>)> {
        permissions()?;
        Ok((Self::default(), None))
    }

    pub fn monitors(&self) -> Vec<Monitor> {
        let mut ids = [0u32; 16];
        let mut count = 0;
        unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        ids.iter()
            .take(count as usize)
            .map(|id| {
                let area = unsafe { CGDisplayBounds(*id) };
                Monitor {
                    x: area.origin.x as i32,
                    y: area.origin.y as i32,
                    width: area.size.x as i32,
                    height: area.size.y as i32,
                }
            })
            .collect()
    }

    pub async fn screenshot(&self) -> Result<Vec<u8>> {
        let monitors = self.monitors();
        let left = monitors.iter().map(|m| m.x).min().context("nenhuma tela")?;
        let top = monitors.iter().map(|m| m.y).min().context("nenhuma tela")?;
        let right = monitors.iter().map(|m| m.x + m.width).max().unwrap_or(left);
        let bottom = monitors.iter().map(|m| m.y + m.height).max().unwrap_or(top);
        // `temp_dir` no macOS é privado do usuário.
        let file = std::env::temp_dir().join(format!("flux-shot-{}.png", std::process::id()));
        let status = std::process::Command::new("screencapture")
            .args(["-x", "-t", "png"])
            .arg(format!("-R{left},{top},{},{}", right - left, bottom - top))
            .arg(&file)
            .status()
            .context("não foi possível capturar a tela")?;
        let png = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        ensure!(status.success(), "o macOS não deixou capturar a tela");
        png.context("o macOS não deixou capturar a tela")
    }

    fn pointer(&self) -> std::sync::MutexGuard<'_, Pointer> {
        self.pointer.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mouse(&self, kind: u32, at: Point, button: Button, clicks: i64) -> Result<()> {
        const CLICK_STATE: u32 = 1;
        let button = match button {
            Button::Left => 0,
            Button::Right => 1,
            Button::Middle => 2,
        };
        let event = unsafe { CGEventCreateMouseEvent(null(), kind, at, button) };
        self.post(event, |event| {
            if clicks > 0 {
                unsafe { CGEventSetIntegerValueField(event, CLICK_STATE, clicks) };
            }
        })
    }

    fn post(&self, event: Ref, prepare: impl FnOnce(Ref)) -> Result<()> {
        ensure!(!event.is_null(), "o macOS recusou a entrada");
        unsafe { CGEventSetFlags(event, self.modifiers.load(Ordering::SeqCst)) };
        prepare(event);
        unsafe {
            CGEventPost(0, event);
            CFRelease(event);
        }
        Ok(())
    }

    pub async fn move_to(&self, x: f64, y: f64) -> Result<()> {
        let at = Point { x, y };
        let held = {
            let mut pointer = self.pointer();
            pointer.at = at;
            pointer.held
        };
        // Com o botão apertado o movimento é um arrasto.
        let kind = match held {
            None => 5,
            Some(Button::Left) => 6,
            Some(Button::Right) => 7,
            Some(Button::Middle) => 27,
        };
        self.mouse(kind, at, held.unwrap_or_default(), 0)
    }

    pub async fn button(&self, button: Button, pressed: bool) -> Result<()> {
        let (at, clicks) = {
            let mut pointer = self.pointer();
            if pressed {
                let at = pointer.at;
                let again = pointer.last.is_some_and(|(when, place)| {
                    when.elapsed() < Duration::from_millis(400)
                        && (place.x - at.x).abs() < 3.0
                        && (place.y - at.y).abs() < 3.0
                });
                pointer.clicks = if again { pointer.clicks + 1 } else { 1 };
                pointer.last = Some((std::time::Instant::now(), at));
            }
            pointer.held = pressed.then_some(button);
            (pointer.at, pointer.clicks)
        };
        let kind = match (button, pressed) {
            (Button::Left, true) => 1,
            (Button::Left, false) => 2,
            (Button::Right, true) => 3,
            (Button::Right, false) => 4,
            (Button::Middle, true) => 25,
            (Button::Middle, false) => 26,
        };
        self.mouse(kind, at, button, clicks)
    }

    pub async fn scroll(&self, dx: f64, dy: f64) -> Result<()> {
        // Em pixels; no macOS, positivo sobe e vai para a esquerda.
        let event =
            unsafe { CGEventCreateScrollWheelEvent2(null(), 0, 2, -dy as i32, -dx as i32, 0) };
        self.post(event, |_| {})
    }

    pub async fn key(&self, key: Key, pressed: bool) -> Result<()> {
        if let Some((code, flag)) = modifier(key.0) {
            if pressed {
                self.modifiers.fetch_or(flag, Ordering::SeqCst);
            } else {
                self.modifiers.fetch_and(!flag, Ordering::SeqCst);
            }
            let event = unsafe { CGEventCreateKeyboardEvent(null(), code, pressed) };
            return self.post(event, |_| {});
        }
        if let Some(code) = special(key.0) {
            let event = unsafe { CGEventCreateKeyboardEvent(null(), code, pressed) };
            return self.post(event, |_| {});
        }
        let c = character(key.0).context("tecla sem equivalente no macOS")?;
        // Em atalho vale a tecla física; em texto, o próprio caractere, em qualquer layout.
        if self.modifiers.load(Ordering::SeqCst) != 0 {
            let code = physical(c).context("o atalho usa uma tecla sem equivalente")?;
            let event = unsafe { CGEventCreateKeyboardEvent(null(), code, pressed) };
            return self.post(event, |_| {});
        }
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        let event = unsafe { CGEventCreateKeyboardEvent(null(), 0, pressed) };
        self.post(event, |event| unsafe {
            CGEventKeyboardSetUnicodeString(event, units.len(), units.as_ptr());
        })
    }

    pub async fn elements(&mut self) -> Result<String> {
        let (app, _) = focused().context("nenhum app em primeiro plano")?;
        let window = app
            .attribute("AXFocusedWindow")
            .context("nenhuma janela em foco; use a captura de tela e o mouse")?;
        let mut lines = vec![format!(
            "Janela: {} — {}",
            app.text("AXTitle").unwrap_or_default(),
            window.text("AXTitle").unwrap_or_default()
        )];
        self.found.clear();
        let mut queue = VecDeque::from([window]);
        let (mut nodes, mut texts) = (0, 0);
        while let Some(element) = queue.pop_front() {
            if nodes >= MAX_NODES || self.found.len() >= MAX_ELEMENTS {
                lines.push("(lista cortada)".into());
                break;
            }
            nodes += 1;
            queue.extend(element.list("AXChildren"));
            let role = element.text("AXRole").unwrap_or_default();
            let label = ["AXTitle", "AXDescription", "AXPlaceholderValue"]
                .iter()
                .filter_map(|name| element.text(name))
                .find(|text| !text.trim().is_empty())
                .unwrap_or_default();
            if role == "AXStaticText" {
                let text = element.text("AXValue").unwrap_or(label);
                if texts < MAX_TEXTS && !text.trim().is_empty() {
                    texts += 1;
                    lines.push(format!("texto \"{}\"", tidy(&text)));
                }
                continue;
            }
            let field = matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox");
            if !(field || element.actions().iter().any(|a| a == "AXPress")) {
                continue;
            }
            let kind = element.text("AXRoleDescription").unwrap_or(role);
            let mut line = format!("[{}] {kind} \"{}\"", self.found.len(), tidy(&label));
            // Senha não se lê.
            if element.text("AXSubrole").as_deref() != Some("AXSecureTextField")
                && let Some(value) = element.text("AXValue")
                && !value.is_empty()
            {
                line.push_str(&format!(" = \"{}\"", tidy(&value)));
            }
            if field {
                line.push_str(" (campo de texto)");
            }
            if element
                .attribute("AXEnabled")
                .and_then(|value| value.0.downcast::<CFBoolean>())
                .is_some_and(|enabled| enabled == CFBoolean::false_value())
            {
                line.push_str(" (desativado)");
            }
            lines.push(line);
            self.found.push(element);
        }
        if self.found.is_empty() {
            lines.push("nada acionável; use a captura de tela e o mouse".into());
        }
        Ok(lines.join("\n"))
    }

    /// Todas as janelas, inclusive as minimizadas: o que já existia não é do agente.
    pub async fn windows(&mut self) -> Vec<(String, String)> {
        window_list(false)
            .into_iter()
            .map(|window| (window.app, window.id))
            .collect()
    }

    pub fn front_window(&self) -> Option<String> {
        let (_, pid) = focused()?;
        window_list(true)
            .into_iter()
            .find(|window| window.pid == pid)
            .map(|window| window.id)
    }

    /// Aperta o botão de fechar da janela em foco. Sem outra janela, encerra o app que o
    /// agente abriu. Diz se a janela sumiu.
    pub(crate) async fn close_window(&mut self, id: &str) -> Result<bool> {
        let (app, pid) = focused().context("nenhum app em primeiro plano")?;
        let button = app
            .attribute("AXFocusedWindow")
            .and_then(|window| window.attribute("AXCloseButton"))
            .context("esta janela não tem botão de fechar")?;
        ensure!(button.perform("AXPress"), "o app não aceitou fechar");
        async_io::Timer::after(Duration::from_millis(700)).await;
        if window_list(true).iter().any(|window| window.id == id) {
            return Ok(false);
        }
        if self.launched.remove(id)
            && window_list(true).iter().all(|window| window.pid != pid)
            && focused().is_some_and(|(_, front)| front == pid)
        {
            let keys = parse_chord("cmd+q")?;
            for key in &keys {
                self.key(*key, true).await?;
            }
            for key in keys.iter().rev() {
                self.key(*key, false).await?;
            }
        }
        Ok(true)
    }

    /// As janelas que já existem, para reconhecer depois as que uma ação criar.
    pub(crate) fn existing(&self) -> HashSet<String> {
        window_list(false).into_iter().map(|w| w.id).collect()
    }

    /// Uma janela que nasceu de uma tecla ou clique do agente (ex.: cmd+n) também é dele.
    pub(crate) async fn adopt(&mut self, before: &HashSet<String>) {
        // A janela leva um instante para aparecer.
        async_io::Timer::after(Duration::from_millis(400)).await;
        let Some((_, front)) = focused() else {
            return;
        };
        let now = window_list(true);
        let ours = now
            .iter()
            .any(|w| w.pid == front && self.launched.contains(&w.id));
        for id in created(before, &now, front) {
            if ours {
                self.launched.insert(id.clone());
            }
            self.opened.insert(id);
        }
    }

    pub async fn press(&self, element: usize) -> Result<()> {
        let element = self.element(element)?;
        if element.perform("AXPress") {
            return Ok(());
        }
        ensure!(
            element.set("AXFocused", &CFBoolean::true_value().as_CFType()),
            "o elemento não aceita ser acionado; clique pela captura de tela"
        );
        Ok(())
    }

    pub async fn set_text(&self, element: usize, text: &str) -> Result<()> {
        let element = self.element(element)?;
        ensure!(
            element.settable("AXValue") && element.set("AXValue", &CFString::new(text).as_CFType()),
            "este elemento não é um campo; clique nele e digite"
        );
        Ok(())
    }

    fn element(&self, id: usize) -> Result<&Element> {
        self.found
            .get(id)
            .context("elemento desconhecido; liste os elementos de novo")
    }

    pub async fn close(self) -> Result<()> {
        Ok(())
    }
}

/// As janelas do app em foco que não existiam antes.
fn created(before: &HashSet<String>, now: &[Window], front: i32) -> Vec<String> {
    now.iter()
        .filter(|w| w.pid == front && !before.contains(&w.id))
        .map(|w| w.id.clone())
        .collect()
}

/// Uma linha só, cortada com aviso.
fn tidy(text: &str) -> String {
    let line = text.replace('\n', "⏎");
    let total = line.chars().count();
    if total <= MAX_VALUE {
        return line;
    }
    let head: String = line.chars().take(MAX_VALUE / 2).collect();
    let tail: String = line.chars().skip(total - MAX_VALUE / 2).collect();
    format!("{head}[…campo cortado: {total} caracteres no total…]{tail}")
}

fn modifier(keysym: i32) -> Option<(u16, u64)> {
    Some(match keysym {
        0xffe3 => (59, CONTROL),
        0xffe1 => (56, SHIFT),
        0xffe9 => (58, OPTION),
        0xffeb => (55, COMMAND),
        _ => return None,
    })
}

/// Os códigos das teclas sem caractere.
fn special(keysym: i32) -> Option<u16> {
    const FUNCTION: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
    Some(match keysym {
        0xff0d => 36,
        0xff09 => 48,
        0x20 => 49,
        0xff1b => ESCAPE,
        0xff08 => 51,
        0xffff => 117,
        0xff52 => 126,
        0xff54 => 125,
        0xff51 => 123,
        0xff53 => 124,
        0xff50 => 115,
        0xff57 => 119,
        0xff55 => 116,
        0xff56 => 121,
        0xffbe..=0xffc9 => FUNCTION[(keysym - 0xffbe) as usize],
        _ => return None,
    })
}

/// A posição da tecla no teclado americano, que o ABNT2 repete nas letras e números.
fn physical(c: char) -> Option<u16> {
    // O índice é o código da tecla; `\0` marca os que não têm caractere.
    const KEYS: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.\0\0`";
    let c = c.to_ascii_lowercase();
    (c != '\0')
        .then(|| KEYS.chars().position(|key| key == c))
        .flatten()
        .map(|code| code as u16)
}

fn character(keysym: i32) -> Option<char> {
    char::from_u32(match keysym {
        0x0100_0000.. => keysym - 0x0100_0000,
        _ => keysym,
    } as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_windows_of_the_app_in_front_belong_to_the_agent() {
        let window = |id: &str, pid| Window {
            id: id.into(),
            pid,
            app: String::new(),
        };
        let now = [window("antiga", 1), window("nova", 1), window("alheia", 2)];
        let before = HashSet::from(["antiga".to_owned()]);
        assert_eq!(created(&before, &now, 1), ["nova"]);
    }

    #[test]
    fn shortcuts_use_the_physical_key_and_typing_keeps_the_character() {
        assert_eq!(physical('a'), Some(0));
        assert_eq!(physical('h'), Some(4));
        assert_eq!(physical('g'), Some(5));
        assert_eq!(physical('Q'), Some(12));
        assert_eq!(physical('w'), Some(13));
        assert_eq!(physical('1'), Some(18));
        assert_eq!(physical('l'), Some(37));
        assert_eq!(physical('m'), Some(46));
        assert_eq!(physical('ç'), None);
        assert_eq!(modifier(0xffeb), Some((55, COMMAND)));
        assert_eq!(character(crate::keysym('ã').0), Some('ã'));
    }
}
