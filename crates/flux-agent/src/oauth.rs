//! "Sign in with ChatGPT" para apps de código aberto (PKCE, retorno em 127.0.0.1).
//! <https://developers.openai.com/siwc/token-sharing-open-source/sign-in>

use std::{path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flux_protocol::tr;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
    signature,
};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::auth::{self, Auth};

const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const DISCOVERY: &str = "https://auth.openai.com/.well-known/openid-configuration";
const RESOURCE: &str = crate::auth::API_BASE;
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";

fn random(bytes: usize) -> Result<String> {
    let mut data = vec![0; bytes];
    SystemRandom::new()
        .fill(&mut data)
        .ok()
        .context("sem gerador aleatório")?;
    Ok(URL_SAFE_NO_PAD.encode(data))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()))
}

/// Identificador estável desta instalação.
fn host_id(home: &Path) -> Result<String> {
    let path = home.join("host_id");
    if let Ok(id) = std::fs::read_to_string(&path)
        && !id.trim().is_empty()
    {
        return Ok(id.trim().to_owned());
    }
    let mut b = [0u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .ok()
        .context("sem gerador aleatório")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let id = format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    );
    auth::write_private(&path, id.as_bytes())?;
    Ok(id)
}

fn authorize_url(
    client_id: Option<&str>,
    host: &str,
    redirect: &str,
    state: &str,
    nonce: &str,
    verifier: &str,
) -> Result<url::Url> {
    let challenge = challenge(verifier);
    let mut params = vec![
        ("client_id", client_id.unwrap_or("dynamic_agent_client")),
        ("ext_agent_host_id", host),
        ("response_type", "code"),
        ("redirect_uri", redirect),
        ("scope", SCOPES),
        ("resource", RESOURCE),
        ("state", state),
        ("nonce", nonce),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
    ];
    // O nome só vai no primeiro registro.
    if client_id.is_none() {
        params.push(("agent_name_hint", "Flux"));
    }
    Ok(url::Url::parse_with_params(AUTHORIZE, params)?)
}

#[derive(Debug, PartialEq)]
struct Callback {
    code: String,
    client_id: String,
}

/// Confere o retorno do navegador contra o pedido que o abriu.
fn callback(target: &str, state: &str, client_id: Option<&str>) -> Result<Callback> {
    let url = url::Url::parse("http://127.0.0.1")?.join(target)?;
    ensure!(url.path() == "/auth/callback", "caminho inesperado");
    let get = |key: &str| {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    ensure!(
        get("state").as_deref() == Some(state),
        tr!(
            "o retorno não é deste pedido de entrada",
            "the callback does not belong to this sign-in"
        )
    );
    if let Some(error) = get("error") {
        bail!("{}: {error}", tr!("entrada recusada", "sign-in refused"));
    }
    let code = get("code").context("retorno sem código")?;
    let returned = get("client_id");
    let client_id = match (client_id, returned) {
        (Some(saved), Some(other)) if saved != other => bail!(tr!(
            "o retorno trouxe outro cadastro",
            "the callback carried another registration"
        )),
        (Some(saved), _) => saved.to_owned(),
        (None, Some(issued)) if issued != "dynamic_agent_client" => issued,
        (None, _) => bail!(tr!("cadastro incompleto", "incomplete registration")),
    };
    Ok(Callback { code, client_id })
}

/// Assinatura, emissor, destinatário, validade e `nonce` do ID token.
fn verify_id_token(token: &str, jwks: &Value, client_id: &str, nonce: &str) -> Result<Value> {
    let invalid = || anyhow::anyhow!(tr!("ID token inválido", "invalid ID token"));
    let mut parts = token.split('.');
    let (Some(head), Some(body), Some(sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        bail!(invalid());
    };
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).map_err(|_| invalid());
    let header: Value = serde_json::from_slice(&decode(head)?)?;
    ensure!(header["alg"] == "RS256", invalid());
    let key = jwks["keys"]
        .as_array()
        .and_then(|keys| keys.iter().find(|k| k["kid"] == header["kid"]))
        .ok_or_else(invalid)?;
    let public = signature::RsaPublicKeyComponents {
        n: decode(key["n"].as_str().ok_or_else(invalid)?)?,
        e: decode(key["e"].as_str().ok_or_else(invalid)?)?,
    };
    public
        .verify(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            &token.as_bytes()[..head.len() + 1 + body.len()],
            &decode(sig)?,
        )
        .map_err(|_| invalid())?;
    let claims: Value = serde_json::from_slice(&decode(body)?)?;
    let audience = claims["aud"] == client_id
        || claims["aud"]
            .as_array()
            .is_some_and(|all| all.iter().any(|a| a == client_id));
    ensure!(
        claims["iss"] == ISSUER
            && audience
            && claims["exp"].as_u64().is_some_and(|exp| exp > auth::now())
            && claims["nonce"] == nonce,
        invalid()
    );
    Ok(claims)
}

async fn token_request(http: &reqwest::Client, form: &[(&str, &str)]) -> Result<Value> {
    let response = http
        .post(TOKEN)
        .form(form)
        .send()
        .await
        .context("sem conexão com a OpenAI")?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    ensure!(
        status.is_success(),
        "{} ({})",
        tr!("a OpenAI recusou a entrada", "OpenAI refused the sign-in"),
        body["error"]["code"]
            .as_str()
            .or_else(|| body["error"].as_str())
            .unwrap_or("?")
    );
    Ok(body)
}

fn credential(body: &Value, client_id: &str, previous: Option<&Auth>) -> Result<Auth> {
    let (old_refresh, old_id, old_email) = match previous {
        Some(Auth::Chatgpt {
            refresh_token,
            id_token,
            email,
            ..
        }) => (refresh_token.as_str(), id_token.as_str(), email.as_str()),
        _ => ("", "", ""),
    };
    let text = |key: &str, old: &str| body[key].as_str().unwrap_or(old).to_owned();
    Ok(Auth::Chatgpt {
        client_id: client_id.to_owned(),
        access_token: body["access_token"]
            .as_str()
            .context("resposta sem token de acesso")?
            .to_owned(),
        refresh_token: text("refresh_token", old_refresh),
        id_token: text("id_token", old_id),
        email: old_email.to_owned(),
        expires_at: auth::now() + body["expires_in"].as_u64().unwrap_or(3600),
    })
}

/// Cada renovação troca o token de renovação: só um processo por vez.
#[cfg(unix)]
pub(crate) fn lock(path: &Path) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.with_extension("lock"))?;
    // SAFETY: o descritor é do arquivo aberto acima, que vive até o fim do bloqueio.
    ensure!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0,
        "não foi possível bloquear a credencial"
    );
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn lock(_: &Path) -> Result<()> {
    Ok(())
}

pub(crate) async fn refresh(http: &reqwest::Client, current: &Auth) -> Result<Auth> {
    let Auth::Chatgpt {
        client_id,
        refresh_token,
        ..
    } = current
    else {
        return Ok(current.clone());
    };
    let body = token_request(
        http,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("resource", RESOURCE),
        ],
    )
    .await?;
    credential(&body, client_id, Some(current))
}

/// Lê a primeira linha do pedido do navegador e responde.
async fn receive(listener: &TcpListener) -> Result<String> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut data = Vec::new();
        let mut chunk = [0; 2048];
        while !data.contains(&b'\n') && data.len() < 16 * 1024 {
            let n = socket.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n]);
        }
        let line = String::from_utf8_lossy(&data);
        let target = line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let found = target.starts_with("/auth/callback?");
        let body = tr!(
            "Pronto. Volte ao terminal do Flux.",
            "Done. Go back to the Flux terminal."
        );
        let reply = if found {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n\
                 Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        } else {
            "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".into()
        };
        socket.write_all(reply.as_bytes()).await?;
        if found {
            return Ok(target);
        }
    }
}

fn open_browser(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program)
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Entra com o ChatGPT e grava a credencial em `home`.
pub async fn login(home: &Path, show: &mut dyn FnMut(&str)) -> Result<()> {
    let registration = home.join("client_id");
    let saved = std::fs::read_to_string(&registration)
        .ok()
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty());
    let listener = match TcpListener::bind("127.0.0.1:1455").await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind("127.0.0.1:0").await?,
    };
    let redirect = format!(
        "http://127.0.0.1:{}/auth/callback",
        listener.local_addr()?.port()
    );
    let (state, nonce, verifier) = (random(24)?, random(24)?, random(48)?);
    let url = authorize_url(
        saved.as_deref(),
        &host_id(home)?,
        &redirect,
        &state,
        &nonce,
        &verifier,
    )?;
    show(url.as_str());
    open_browser(url.as_str());

    let target = tokio::time::timeout(Duration::from_secs(600), receive(&listener))
        .await
        .context(tr!("a entrada demorou demais", "the sign-in timed out"))??;
    let callback = callback(&target, &state, saved.as_deref())?;
    let http = reqwest::Client::new();
    let body = token_request(
        &http,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &callback.client_id),
            ("code", &callback.code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("resource", RESOURCE),
        ],
    )
    .await?;
    ensure!(
        body["scope"]
            .as_str()
            .is_some_and(|scope| scope.split(' ').any(|s| s == PLAN_SCOPE)),
        tr!(
            "o uso do seu plano do ChatGPT não foi autorizado; entre de novo e marque a permissão",
            "use of your ChatGPT plan was not granted; sign in again and allow it"
        )
    );
    let discovery: Value = http.get(DISCOVERY).send().await?.json().await?;
    let jwks_uri = discovery["jwks_uri"]
        .as_str()
        .filter(|uri| uri.starts_with("https://auth.openai.com/"))
        .context("endereço de chaves inesperado")?;
    let jwks: Value = http.get(jwks_uri).send().await?.json().await?;
    let claims = verify_id_token(
        body["id_token"].as_str().context("resposta sem ID token")?,
        &jwks,
        &callback.client_id,
        &nonce,
    )?;
    let mut credential = credential(&body, &callback.client_id, None)?;
    if let Auth::Chatgpt { email, .. } = &mut credential {
        *email = claims["email"].as_str().unwrap_or_default().to_owned();
    }
    auth::write_private(&registration, callback.client_id.as_bytes())?;
    credential.save(&auth::file(home, "chatgpt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_sign_in_registers_and_later_ones_reuse_the_client() {
        let query = |client: Option<&str>| {
            authorize_url(
                client,
                "urn:uuid:x",
                "http://127.0.0.1:1455/auth/callback",
                "s",
                "n",
                "v",
            )
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>()
        };
        let first = query(None);
        assert_eq!(first["client_id"], "dynamic_agent_client");
        assert_eq!(first["agent_name_hint"], "Flux");
        assert_eq!(first["code_challenge_method"], "S256");
        assert!(first["scope"].contains(PLAN_SCOPE));
        let again = query(Some("oaiapp_1"));
        assert_eq!(again["client_id"], "oaiapp_1");
        assert!(!again.contains_key("agent_name_hint"));
    }

    #[test]
    fn the_callback_must_belong_to_this_attempt() {
        let ok = "/auth/callback?code=c&state=s&client_id=oaiapp_1";
        assert_eq!(callback(ok, "s", None).unwrap().client_id, "oaiapp_1");
        assert!(callback(ok, "outro", None).is_err());
        assert!(callback(ok, "s", Some("oaiapp_2")).is_err());
        assert!(callback("/auth/callback?code=c&state=s", "s", None).is_err());
        assert!(callback("/auth/callback?error=access_denied&state=s", "s", None).is_err());
    }

    #[test]
    fn id_token_is_checked_against_the_published_key() {
        // Gerado com `openssl` e uma chave descartada.
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/idtoken.json")).unwrap();
        let (token, jwks) = (fixture["token"].as_str().unwrap(), &fixture["jwks"]);
        let claims = verify_id_token(token, jwks, "oaiapp_teste", "n1").unwrap();
        assert_eq!(claims["email"], "a@example.com");
        assert!(verify_id_token(token, jwks, "outro", "n1").is_err());
        assert!(verify_id_token(token, jwks, "oaiapp_teste", "n2").is_err());
        // Um caractere trocado no corpo derruba a assinatura.
        let forged = token.replacen(".ey", ".eY", 1);
        assert!(verify_id_token(&forged, jwks, "oaiapp_teste", "n1").is_err());
    }

    #[test]
    fn the_host_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let first = host_id(dir.path()).unwrap();
        assert!(
            first.starts_with("urn:uuid:") && first.len() == 45,
            "{first}"
        );
        assert_eq!(host_id(dir.path()).unwrap(), first);
    }

    #[tokio::test]
    async fn the_local_listener_ignores_other_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            for target in ["/favicon.ico", "/auth/callback?code=c"] {
                let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
                let request = format!("GET {target} HTTP/1.1\r\n\r\n");
                socket.write_all(request.as_bytes()).await.unwrap();
                let mut reply = Vec::new();
                socket.read_to_end(&mut reply).await.unwrap();
            }
        });
        assert_eq!(receive(&listener).await.unwrap(), "/auth/callback?code=c");
        browser.await.unwrap();
    }
}
