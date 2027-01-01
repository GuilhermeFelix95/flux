//! UI Automation. Os objetos COM não trocam de thread, então vivem numa só deles.

use std::sync::{
    Mutex,
    mpsc::{Receiver, Sender, channel},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
                IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
                IUIAutomationValuePattern, TreeScope_Descendants, UIA_InvokePatternId,
                UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
            },
            WindowsAndMessaging::GetForegroundWindow,
        },
    },
    core::BSTR,
};

const MAX_NODES: i32 = 1500;
const MAX_ELEMENTS: usize = 200;

enum Request {
    List,
    Press(usize),
    SetText(usize, String),
}

pub(crate) struct Automation {
    requests: Sender<Request>,
    replies: Mutex<Receiver<Result<String>>>,
}

impl Automation {
    pub(crate) fn start() -> Result<Self> {
        let (requests, incoming) = channel();
        let (outgoing, replies) = channel();
        std::thread::spawn(move || serve(incoming, outgoing));
        Ok(Self {
            requests,
            replies: Mutex::new(replies),
        })
    }

    fn ask(&self, request: Request) -> Result<String> {
        // Um pedido por vez: a resposta é sempre a do pedido recém-enviado.
        let replies = self.replies.lock().unwrap_or_else(|e| e.into_inner());
        self.requests
            .send(request)
            .ok()
            .context("acessibilidade indisponível")?;
        replies.recv().context("acessibilidade indisponível")?
    }

    pub(crate) fn list(&self) -> Result<String> {
        self.ask(Request::List)
    }

    pub(crate) fn press(&self, element: usize) -> Result<()> {
        self.ask(Request::Press(element)).map(drop)
    }

    pub(crate) fn set_text(&self, element: usize, text: &str) -> Result<()> {
        self.ask(Request::SetText(element, text.to_owned()))
            .map(drop)
    }
}

fn serve(requests: Receiver<Request>, replies: Sender<Result<String>>) {
    let automation: windows::core::Result<IUIAutomation> = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
    };
    let mut found = Vec::new();
    for request in requests {
        let reply = match &automation {
            Ok(automation) => handle(automation, request, &mut found),
            Err(error) => Err(error.clone().into()),
        };
        if replies.send(reply).is_err() {
            break;
        }
    }
}

fn handle(
    automation: &IUIAutomation,
    request: Request,
    found: &mut Vec<IUIAutomationElement>,
) -> Result<String> {
    match request {
        Request::List => list(automation, found),
        Request::Press(id) => press(element(found, id)?).map(|()| String::new()),
        Request::SetText(id, text) => unsafe {
            let value: IUIAutomationValuePattern = element(found, id)?
                .GetCurrentPatternAs(UIA_ValuePatternId)
                .context("este elemento não é um campo; clique nele e digite")?;
            value.SetValue(&BSTR::from(text.as_str()))?;
            Ok(String::new())
        },
    }
}

fn element(found: &[IUIAutomationElement], id: usize) -> Result<&IUIAutomationElement> {
    found
        .get(id)
        .context("elemento desconhecido; liste os elementos de novo")
}

fn press(element: &IUIAutomationElement) -> Result<()> {
    unsafe {
        if let Ok(invoke) =
            element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
        {
            invoke.Invoke()?;
        } else if let Ok(toggle) =
            element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
        {
            toggle.Toggle()?;
        } else if let Ok(item) = element
            .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        {
            item.Select()?;
        } else {
            bail!("o elemento não aceita ser acionado; clique pela captura de tela");
        }
    }
    Ok(())
}

fn list(automation: &IUIAutomation, found: &mut Vec<IUIAutomationElement>) -> Result<String> {
    found.clear();
    unsafe {
        let window = automation
            .ElementFromHandle(GetForegroundWindow())
            .context("nenhuma janela em primeiro plano")?;
        let mut lines = vec![format!(
            "Janela: {}",
            window.CurrentName().unwrap_or_default()
        )];
        let all = window.FindAll(TreeScope_Descendants, &automation.CreateTrueCondition()?)?;
        let count = all.Length()?;
        for index in 0..count.min(MAX_NODES) {
            if found.len() >= MAX_ELEMENTS {
                break;
            }
            let Ok(element) = all.GetElement(index) else {
                continue;
            };
            let editable = element.GetCurrentPattern(UIA_ValuePatternId).is_ok();
            let acts = [
                UIA_InvokePatternId,
                UIA_TogglePatternId,
                UIA_SelectionItemPatternId,
            ]
            .into_iter()
            .any(|id| element.GetCurrentPattern(id).is_ok());
            if !(editable || acts) || element.CurrentIsOffscreen().is_ok_and(|off| off.as_bool()) {
                continue;
            }
            let kind = element.CurrentLocalizedControlType().unwrap_or_default();
            let name = element.CurrentName().unwrap_or_default().to_string();
            let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
            let name: String = name.chars().take(80).collect();
            let field = if editable { " (campo de texto)" } else { "" };
            lines.push(format!("[{}] {kind} \"{name}\"{field}", found.len()));
            found.push(element);
        }
        if found.is_empty() {
            lines.push("nada acionável; use a captura de tela e o mouse".into());
        } else if count > MAX_NODES || found.len() >= MAX_ELEMENTS {
            lines.push("(lista cortada)".into());
        }
        Ok(lines.join("\n"))
    }
}
