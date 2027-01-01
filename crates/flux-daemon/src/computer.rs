//! Computer use: quem está com a tela, a fila entre conversas, a parada e as capturas.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, ensure};
use base64::Engine;
use flux_computer::{Action, Desktop, Outcome};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::server::Daemon;

const TOKEN: &str = "computer_restore_token";
const STOPPED: &str = "o usuário parou o controle do computador";

#[derive(Default)]
struct Owner {
    thread: Option<String>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub(crate) struct Computer {
    owner: Mutex<Owner>,
    freed: Notify,
    desktop: tokio::sync::Mutex<Option<Desktop>>,
    shot: AtomicU64,
    /// Pedidos da janela que citaram `@computer` e ainda não viraram turno.
    asked: Mutex<Vec<(String, String)>>,
    /// O atalho global já foi pedido ao sistema.
    listening: AtomicBool,
}

impl Computer {
    fn asked(&self) -> std::sync::MutexGuard<'_, Vec<(String, String)>> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn ask(&self, thread: &str, text: &str) {
        self.asked().push((thread.to_owned(), text.to_owned()));
    }

    /// Verdadeiro uma vez para cada pedido anotado por `ask`.
    pub(crate) fn take_ask(&self, thread: &str, text: &str) -> bool {
        let mut asked = self.asked();
        let found = asked.iter().position(|(t, x)| t == thread && x == text);
        found.map(|at| asked.remove(at)).is_some()
    }

    fn owner(&self) -> std::sync::MutexGuard<'_, Owner> {
        self.owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Espera a vez desta conversa. `alive` deixa de valer se o turno que pediu acabar.
    pub(crate) async fn acquire(
        &self,
        thread: &str,
        alive: impl Fn() -> bool,
        mut waiting: impl FnMut(),
    ) -> Result<Arc<AtomicBool>> {
        let mut told = false;
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            {
                let mut owner = self.owner();
                ensure!(alive(), "a resposta que pediu o controle já terminou");
                match &owner.thread {
                    None => {
                        owner.thread = Some(thread.to_owned());
                        owner.stop = Arc::default();
                        return Ok(Arc::clone(&owner.stop));
                    }
                    Some(holder) if holder == thread => {
                        ensure!(!owner.stop.load(Ordering::SeqCst), STOPPED);
                        return Ok(Arc::clone(&owner.stop));
                    }
                    Some(_) => {}
                }
            }
            if !told {
                told = true;
                waiting();
            }
            freed.await;
        }
    }

    /// Fim do turno: libera a tela. Devolve `true` se esta conversa a segurava.
    pub(crate) fn release(&self, thread: &str) -> bool {
        let held = {
            let mut owner = self.owner();
            let held = owner.thread.as_deref() == Some(thread);
            if held {
                owner.thread = None;
            }
            held
        };
        // Acorda também quem desistiu de esperar.
        self.freed.notify_waiters();
        held
    }

    /// Botão ou atalho de parar: trava as próximas ações e diz quem tinha a tela.
    pub(crate) fn stop(&self) -> Option<String> {
        let owner = self.owner();
        owner.stop.store(true, Ordering::SeqCst);
        owner.thread.clone()
    }

    /// Fecha a sessão do sistema (some o aviso de controle remoto) se ninguém a usa.
    pub(crate) async fn close_if_idle(&self) {
        let mut desktop = self.desktop.lock().await;
        if self.owner().thread.is_none()
            && let Some(open) = desktop.take()
            && let Err(error) = open.close().await
        {
            eprintln!("computer use: {error:#}");
        }
    }

    /// Executa no desktop. `token` guarda a autorização para o sistema não perguntar de novo.
    pub(crate) async fn perform(
        &self,
        action: &Action,
        stop: &AtomicBool,
        token: Option<String>,
        save_token: impl FnOnce(&str),
    ) -> Result<Outcome> {
        let mut desktop = self.desktop.lock().await;
        if desktop.is_none() {
            let (open, token) = Desktop::open(token.as_deref()).await?;
            if let Some(token) = token {
                save_token(&token);
            }
            *desktop = Some(open);
        }
        let result = desktop
            .as_mut()
            .context("sem sessão de controle")?
            .perform(action, stop)
            .await;
        // O sistema pode ter encerrado a sessão (ex.: pelo aviso do GNOME): reabre na próxima.
        if result.is_err() && !stop.load(Ordering::SeqCst) && matches!(action, Action::Screenshot) {
            *desktop = None;
        }
        result
    }

    /// Resposta MCP da ação; a captura também vai para um arquivo temporário do chat.
    pub(crate) fn reply(&self, dir: &Path, outcome: Outcome) -> Result<(Value, Option<PathBuf>)> {
        let text = |text: &str| (json!({"content": [{"type": "text", "text": text}]}), None);
        let view = match outcome {
            Outcome::Seen(view) => view,
            Outcome::Listed(elements) => return Ok(text(&elements)),
            Outcome::Done => return Ok(text("feito; confira o resultado antes do próximo passo")),
        };
        private_dir(dir)?;
        let path = dir.join(format!("{}.png", self.shot.fetch_add(1, Ordering::SeqCst)));
        std::fs::write(&path, &view.png)?;
        let size = format!(
            "captura {}x{}; use estas coordenadas nas próximas ações",
            view.width, view.height
        );
        let data = base64::engine::general_purpose::STANDARD.encode(&view.png);
        Ok((
            json!({"content": [
                {"type": "text", "text": size},
                {"type": "image", "data": data, "mimeType": "image/png"},
            ]}),
            Some(path),
        ))
    }
}

fn private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Tira imagens dos resultados de ferramenta antes de irem para o histórico no banco.
pub(crate) fn strip_images(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let is_image = map.get("type").and_then(Value::as_str) == Some("image");
            if is_image {
                map.remove("data");
                map.remove("source");
            }
            map.values_mut().for_each(strip_images);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_images),
        // Alguns agentes devolvem o resultado como um JSON em texto.
        Value::String(text) if text.len() > 10_000 && text.contains("\"image\"") => {
            *text = "[captura de tela não guardada]".into();
        }
        _ => {}
    }
}

/// Pedido `computer.action` do MCP: confere a liberação, espera a vez e executa.
pub(crate) async fn run(daemon: &Arc<Daemon>, params: Value) -> Result<Value> {
    let thread = params["thread_id"]
        .as_str()
        .context("faltou thread_id")?
        .to_owned();
    let action: Action = serde_json::from_value(params.clone()).context("ação inválida")?;
    ensure!(
        crate::acp::computer_enabled(&daemon.db(), &thread),
        "o computer use não foi liberado neste pedido; o usuário libera citando @computer ou ativando nas configurações"
    );
    let turn = daemon
        .agents
        .running_turn(daemon, &thread)?
        .context("não há resposta em andamento")?;
    let alive = || daemon.agents.running_turn(daemon, &thread).ok().flatten() == Some(turn);
    let stop = daemon
        .computer
        .acquire(&thread, alive, || {
            announce(daemon, &thread, json!({"state": "waiting"}));
        })
        .await?;
    announce(daemon, &thread, json!({"state": "active"}));
    listen_stop_shortcut(daemon);
    let token = crate::acp::load_pref(&daemon.db(), TOKEN);
    let outcome = daemon
        .computer
        .perform(&action, &stop, token, |token| {
            crate::acp::save_pref(&daemon.db(), TOKEN, token);
        })
        .await?;
    let (reply, image) = daemon.computer.reply(&shots(daemon, &thread), outcome)?;
    announce(
        daemon,
        &thread,
        json!({"state": "active", "summary": action.summary(), "image": image}),
    );
    Ok(reply)
}

/// Botão, atalho ou cartão: trava as ações e cancela a resposta de quem tem a tela.
pub(crate) fn stop(daemon: &Arc<Daemon>) -> Result<()> {
    if let Some(thread) = daemon.computer.stop() {
        daemon
            .agents
            .call(daemon, "acp.cancel", json!({"thread_id": thread}))?;
    }
    Ok(())
}

/// Registrado no primeiro uso; se o sistema recusar, o botão continua valendo.
fn listen_stop_shortcut(daemon: &Arc<Daemon>) {
    if daemon.computer.listening.swap(true, Ordering::SeqCst) {
        return;
    }
    let daemon = Arc::clone(daemon);
    tokio::spawn(async move {
        let pressed = || {
            if let Err(error) = stop(&daemon) {
                eprintln!("computer use: {error:#}");
            }
        };
        if let Err(error) = flux_computer::on_stop_shortcut(pressed).await {
            eprintln!("atalho de parada indisponível: {error:#}");
        }
    });
}

/// Fim de turno: devolve a tela e apaga as capturas desta conversa.
pub(crate) fn finished(daemon: &Daemon, thread: &str) {
    let held = daemon.computer.release(thread);
    let _ = std::fs::remove_dir_all(shots(daemon, thread));
    if held {
        announce(daemon, thread, json!({"state": "idle"}));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let computer = Arc::clone(&daemon.computer);
            runtime.spawn(async move { computer.close_if_idle().await });
        }
    }
}

fn shots(daemon: &Daemon, thread: &str) -> PathBuf {
    daemon.paths.runtime.join("computer").join(thread)
}

fn announce(daemon: &Daemon, thread: &str, data: Value) {
    daemon.agents.announce(daemon, thread, "computer", data);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn only_one_conversation_holds_the_screen_and_the_next_waits() {
        let computer = Arc::new(Computer::default());
        computer.acquire("a", || true, || {}).await.unwrap();
        let waiter = tokio::spawn({
            let computer = Arc::clone(&computer);
            async move { computer.acquire("b", || true, || {}).await.is_ok() }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished());
        assert!(computer.release("a"));
        assert!(waiter.await.unwrap());
        assert!(!computer.release("a"));
    }

    #[tokio::test]
    async fn stop_blocks_the_owner_until_its_turn_ends() {
        let computer = Computer::default();
        let flag = computer.acquire("a", || true, || {}).await.unwrap();
        assert_eq!(computer.stop().as_deref(), Some("a"));
        assert!(flag.load(Ordering::SeqCst));
        assert!(computer.acquire("a", || true, || {}).await.is_err());
        computer.release("a");
        assert!(computer.acquire("a", || true, || {}).await.is_ok());
    }

    #[tokio::test]
    async fn a_waiter_whose_turn_ended_does_not_take_the_screen() {
        let computer = Computer::default();
        assert!(computer.acquire("b", || false, || {}).await.is_err());
        assert!(computer.acquire("a", || true, || {}).await.is_ok());
    }

    #[test]
    fn screenshots_never_reach_the_history() {
        let big = format!(
            "[{{\"type\":\"image\",\"data\":\"{}\"}}]",
            "A".repeat(20_000)
        );
        let mut event = json!({
            "content": [{"type": "content", "content": {"type": "image", "data": "AAAA"}}],
            "rawOutput": big,
            "title": "computer_screenshot",
        });
        strip_images(&mut event);
        let saved = event.to_string();
        assert!(!saved.contains("AAAA"));
        assert!(saved.contains("computer_screenshot"));
    }
}
