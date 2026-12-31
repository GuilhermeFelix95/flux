//! Lê favoritos e cookies dos navegadores instalados. Só lê: os perfis originais não mudam.

use flux_protocol::tr;
use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use flux_protocol::{BrowserBookmark, BrowserSource};
use rusqlite::Connection;
use serde_json::{Value, json};

/// Nome, pastas possíveis (a partir da home) e atributo da chave no chaveiro.
const CHROMIUM: [(&str, &[&str], &str); 8] = [
    (
        "Chromium",
        &[
            ".config/chromium",
            "snap/chromium/common/chromium",
            ".var/app/org.chromium.Chromium/config/chromium",
        ],
        "chromium",
    ),
    (
        "Google Chrome",
        &[
            ".config/google-chrome",
            ".var/app/com.google.Chrome/config/google-chrome",
        ],
        "chrome",
    ),
    (
        "Brave",
        &[
            ".config/BraveSoftware/Brave-Browser",
            "snap/brave/current/.config/BraveSoftware/Brave-Browser",
            ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser",
        ],
        "brave",
    ),
    (
        "Microsoft Edge",
        &[
            ".config/microsoft-edge",
            ".var/app/com.microsoft.Edge/config/microsoft-edge",
        ],
        "chromium",
    ),
    ("Vivaldi", &[".config/vivaldi"], "chrome"),
    ("Opera", &[".config/opera"], "chromium"),
    ("BrowserOS", &[".config/browser-os"], "chromium"),
    ("BrowserClaw", &[".config/browser-claw"], "chromium"),
];
/// Firefox e derivados: mesmo formato de perfil.
const FIREFOX: [(&str, &[&str]); 3] = [
    (
        "Firefox",
        &[
            ".mozilla/firefox",
            ".config/mozilla/firefox",
            "snap/firefox/common/.mozilla/firefox",
            ".var/app/org.mozilla.firefox/.mozilla/firefox",
        ],
    ),
    (
        "Zen",
        &[".zen", ".config/zen", ".var/app/app.zen_browser.zen/.zen"],
    ),
    (
        "LibreWolf",
        &[
            ".librewolf",
            ".var/app/io.gitlab.librewolf-community/.librewolf",
        ],
    ),
];
const MAX_BOOKMARKS: usize = 2000;

pub struct Data {
    /// No formato de `agent-browser cookies set --curl`.
    pub cookies: Vec<Value>,
    pub bookmarks: Vec<BrowserBookmark>,
    pub passwords: Vec<Password>,
    /// Cookies e senhas que não puderam ser lidos.
    pub unreadable: usize,
}

impl Data {
    /// `__Host-` não volta quando a sessão salva é restaurada: conta como não importado.
    fn push(&mut self, cookie: Cookie) {
        if cookie.name.starts_with("__Host-") {
            self.unreadable += 1;
        } else {
            self.cookies.push(cookie.json());
        }
    }
}

pub struct Password {
    pub url: String,
    pub username: String,
    pub password: String,
}

/// Perfis encontrados nesta máquina. O `id` é a própria pasta do perfil.
pub fn sources(home: &Path) -> Vec<BrowserSource> {
    let mut found = Vec::new();
    let mut add = |name: &str, dir: PathBuf| {
        let profile = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.push(BrowserSource {
            id: dir.to_string_lossy().into_owned(),
            name: name.to_owned(),
            profile,
        });
    };
    for (name, roots) in FIREFOX {
        for root in roots {
            for dir in subdirs(&home.join(root)) {
                if is_firefox(&dir) {
                    add(name, dir);
                }
            }
        }
    }
    for (name, roots, _) in CHROMIUM {
        for root in roots {
            let root = home.join(root);
            // O Opera guarda o perfil na própria raiz.
            for dir in std::iter::once(root.clone()).chain(subdirs(&root)) {
                if cookie_file(&dir).is_some() || dir.join("Bookmarks").is_file() {
                    add(name, dir);
                }
            }
        }
    }
    found
}

fn is_firefox(dir: &Path) -> bool {
    dir.join("cookies.sqlite").is_file() || dir.join("places.sqlite").is_file()
}

fn subdirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn cookie_file(dir: &Path) -> Option<PathBuf> {
    ["Network/Cookies", "Cookies"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

/// Só aceita uma pasta que a própria detecção encontrou.
pub fn read(home: &Path, id: &str, tmp: &Path) -> Result<Data> {
    let source = sources(home)
        .into_iter()
        .find(|source| source.id == id)
        .context(tr!("navegador não encontrado", "browser not found"))?;
    let dir = PathBuf::from(&source.id);
    if is_firefox(&dir) {
        return firefox(&dir, tmp);
    }
    let app = CHROMIUM
        .iter()
        .find(|(name, ..)| *name == source.name)
        .map_or("chromium", |(.., app)| app);
    chromium(&dir, tmp, app)
}

/// Cópia privada: o navegador aberto mantém o original travado.
struct Copy {
    dir: PathBuf,
    db: Connection,
}

impl Copy {
    fn open(source: &Path, tmp: &Path) -> Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let dir = tmp.join(format!("browser-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let to = dir.join("db");
        fs::copy(source, &to).with_context(|| format!("ler {}", source.display()))?;
        let mut wal = source.as_os_str().to_owned();
        wal.push("-wal");
        if Path::new(&wal).is_file() {
            fs::copy(&wal, dir.join("db-wal"))?;
        }
        let db = Connection::open(&to)?;
        Ok(Self { dir, db })
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Cookie {
    host: String,
    name: String,
    value: String,
    path: String,
    /// Segundos desde 1970; zero é cookie de sessão.
    expires: i64,
    secure: bool,
    http_only: bool,
    same_site: i64,
}

impl Cookie {
    fn json(self) -> Value {
        let mut value = json!({
            "name": self.name, "value": self.value, "domain": self.host, "path": self.path,
            "secure": self.secure, "httpOnly": self.http_only,
        });
        if self.expires > 0 {
            value["expires"] = self.expires.into();
        }
        // `None` sem `Secure` é recusado pelo Chromium.
        match self.same_site {
            0 if self.secure => value["sameSite"] = "None".into(),
            1 => value["sameSite"] = "Lax".into(),
            2 => value["sameSite"] = "Strict".into(),
            _ => {}
        }
        value
    }
}

fn firefox(dir: &Path, tmp: &Path) -> Result<Data> {
    let mut data = Data {
        cookies: Vec::new(),
        bookmarks: Vec::new(),
        passwords: Vec::new(),
        unreadable: 0,
    };
    let cookies = dir.join("cookies.sqlite");
    if cookies.is_file() {
        let copy = Copy::open(&cookies, tmp)?;
        // Cookies de contêineres (`originAttributes`) ficam de fora.
        let mut query = copy.db.prepare(
            "SELECT host, name, value, path, expiry, isSecure, isHttpOnly, sameSite
             FROM moz_cookies WHERE originAttributes = ''",
        )?;
        let rows = query.query_map([], |row| {
            let expiry: i64 = row.get(4)?;
            Ok(Cookie {
                host: row.get(0)?,
                name: row.get(1)?,
                value: row.get(2)?,
                path: row.get(3)?,
                // Versões novas gravam em milissegundos.
                expires: if expiry > 100_000_000_000 {
                    expiry / 1000
                } else {
                    expiry
                },
                secure: row.get(5)?,
                http_only: row.get(6)?,
                same_site: row.get(7)?,
            })
        })?;
        for row in rows {
            data.push(row?);
        }
    }
    let places = dir.join("places.sqlite");
    if places.is_file() {
        let copy = Copy::open(&places, tmp)?;
        let mut query = copy.db.prepare(
            "SELECT COALESCE(b.title, p.url), p.url FROM moz_bookmarks b
             JOIN moz_places p ON p.id = b.fk WHERE b.type = 1
             AND (p.url LIKE 'http://%' OR p.url LIKE 'https://%')
             ORDER BY b.id LIMIT ?1",
        )?;
        let rows = query.query_map([MAX_BOOKMARKS as i64], |row| {
            Ok(BrowserBookmark {
                title: row.get(0)?,
                url: row.get(1)?,
            })
        })?;
        for row in rows {
            data.bookmarks.push(row?);
        }
    }
    Ok(data)
}

fn chromium(dir: &Path, tmp: &Path, app: &str) -> Result<Data> {
    let mut data = Data {
        cookies: Vec::new(),
        bookmarks: Vec::new(),
        passwords: Vec::new(),
        unreadable: 0,
    };
    let mut keys = Keys { app, stored: None };
    for name in ["Login Data", "Login Data For Account"] {
        let file = dir.join(name);
        if file.is_file() {
            passwords(&file, tmp, &mut keys, &mut data)?;
        }
    }
    if let Ok(text) = fs::read_to_string(dir.join("Bookmarks")) {
        let tree: Value = serde_json::from_str(&text)
            .context(tr!("favoritos ilegíveis", "unreadable bookmarks"))?;
        for root in tree["roots"].as_object().into_iter().flatten() {
            collect(root.1, &mut data.bookmarks);
        }
    }
    let Some(file) = cookie_file(dir) else {
        return Ok(data);
    };
    let copy = Copy::open(&file, tmp)?;
    let version: i64 = copy
        .db
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut query = copy.db.prepare(
        "SELECT host_key, name, value, encrypted_value, path, expires_utc,
                is_secure, is_httponly, samesite FROM cookies",
    )?;
    let rows = query.query_map([], |row| {
        let expires: i64 = row.get(5)?;
        Ok((
            Cookie {
                host: row.get(0)?,
                name: row.get(1)?,
                value: row.get(2)?,
                path: row.get(4)?,
                // Microssegundos desde 1601.
                expires: if expires == 0 {
                    0
                } else {
                    expires / 1_000_000 - 11_644_473_600
                },
                secure: row.get(6)?,
                http_only: row.get(7)?,
                same_site: row.get(8)?,
            },
            row.get::<_, Vec<u8>>(3)?,
        ))
    })?;
    for row in rows {
        let (mut cookie, encrypted) = row?;
        if !encrypted.is_empty() {
            match keys.open(&encrypted, version)? {
                Some(value) => cookie.value = value,
                None => {
                    data.unreadable += 1;
                    continue;
                }
            }
        }
        data.push(cookie);
    }
    Ok(data)
}

/// Chaves de um perfil Chromium; o chaveiro só é consultado se algum valor pedir.
struct Keys<'a> {
    app: &'a str,
    stored: Option<[u8; 16]>,
}

impl Keys<'_> {
    fn open(&mut self, encrypted: &[u8], version: i64) -> Result<Option<String>> {
        let key = match encrypted.get(..3) {
            Some(b"v10") => key(b"peanuts"),
            Some(b"v11") => match self.stored {
                Some(stored) => stored,
                None => *self.stored.insert(key(&keyring_password(self.app)?)),
            },
            _ => return Ok(None),
        };
        Ok(decrypt(&key, &encrypted[3..], version))
    }
}

fn passwords(file: &Path, tmp: &Path, keys: &mut Keys, data: &mut Data) -> Result<()> {
    let copy = Copy::open(file, tmp)?;
    let mut query = copy.db.prepare(
        "SELECT origin_url, username_value, password_value FROM logins
         WHERE blacklisted_by_user = 0 AND username_value != '' AND length(password_value) > 0
         AND (origin_url LIKE 'http://%' OR origin_url LIKE 'https://%')",
    )?;
    let rows = query.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get::<_, Vec<u8>>(2)?))
    })?;
    for row in rows {
        let (url, username, encrypted) = row?;
        // Senhas não levam o SHA-256 do domínio que os cookies levam.
        match keys.open(&encrypted, 0)? {
            Some(password) => data.passwords.push(Password {
                url,
                username,
                password,
            }),
            None => data.unreadable += 1,
        }
    }
    Ok(())
}

fn collect(node: &Value, out: &mut Vec<BrowserBookmark>) {
    if out.len() >= MAX_BOOKMARKS {
        return;
    }
    if let Some(url) = node["url"].as_str()
        && (url.starts_with("http://") || url.starts_with("https://"))
    {
        out.push(BrowserBookmark {
            title: node["name"].as_str().unwrap_or(url).to_owned(),
            url: url.to_owned(),
        });
    }
    for child in node["children"].as_array().into_iter().flatten() {
        collect(child, out);
    }
}

fn key(password: &[u8]) -> [u8; 16] {
    let mut key = [0; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, b"saltysalt", 1, &mut key);
    key
}

fn decrypt(key: &[u8; 16], encrypted: &[u8], version: i64) -> Option<String> {
    use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};

    let mut buffer = encrypted.to_vec();
    let plain = cbc::Decryptor::<aes::Aes128>::new(&(*key).into(), &[b' '; 16].into())
        .decrypt_padded::<Pkcs7>(&mut buffer)
        .ok()?;
    // Da versão 24 em diante o valor começa com o SHA-256 do domínio.
    let skip = if version >= 24 { 32 } else { 0 };
    String::from_utf8(plain.get(skip..)?.to_vec()).ok()
}

#[cfg(target_os = "linux")]
fn keyring_password(app: &str) -> Result<Vec<u8>> {
    async_io::block_on(async {
        let service = oo7::dbus::Service::encrypted().await.context(tr!(
            "chaveiro do sistema indisponível",
            "system keyring unavailable"
        ))?;
        let collection = service
            .with_alias(oo7::dbus::Service::DEFAULT_COLLECTION)
            .await
            .context(tr!("consultar o chaveiro", "query the keyring"))?
            .context(tr!("chaveiro padrão ausente", "default keyring missing"))?;
        let items = collection
            .search_items(&[("application", app)])
            .await
            .context(tr!("consultar o chaveiro", "query the keyring"))?;
        let item = items.first().context(tr!(
            "o chaveiro não tem a chave deste navegador",
            "the keyring does not have this browser's key"
        ))?;
        item.unlock(None).await.context("chaveiro bloqueado")?;
        let secret = item.secret().await.context(tr!(
            "ler a chave no chaveiro",
            "read the key from the keyring"
        ))?;
        Ok(secret.as_bytes().to_vec())
    })
}

#[cfg(not(target_os = "linux"))]
fn keyring_password(_: &str) -> Result<Vec<u8>> {
    anyhow::bail!(tr!(
        "importar deste navegador só funciona no Linux",
        "importing from this browser only works on Linux"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_firefox_and_chromium_profiles_without_touching_them() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let fox = home.join(".mozilla/firefox/abc.default");
        fs::create_dir_all(&fox)?;
        let db = Connection::open(fox.join("cookies.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE moz_cookies (host, name, value, path, expiry, isSecure, isHttpOnly,
                sameSite, originAttributes);
             INSERT INTO moz_cookies VALUES ('.x.com','a','1','/',2000000000000,1,1,1,''),
                ('.x.com','contêiner','2','/',0,1,1,0,'^userContextId=1');",
        )?;
        let db = Connection::open(fox.join("places.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE moz_places (id, url);
             CREATE TABLE moz_bookmarks (id, type, fk, title);
             INSERT INTO moz_places VALUES (1,'https://x.com'), (2,'javascript:alert(1)');
             INSERT INTO moz_bookmarks VALUES (1,1,1,'X'), (2,1,2,'script');",
        )?;
        let chrome = home.join(".config/chromium/Default");
        fs::create_dir_all(&chrome)?;
        fs::write(
            chrome.join("Bookmarks"),
            r#"{"roots":{"bar":{"children":[{"name":"Y","url":"https://y.com"}]}}}"#,
        )?;

        let found = sources(home);
        assert_eq!(found.len(), 2);
        let data = read(home, &found[0].id, home)?;
        assert_eq!(data.cookies.len(), 1);
        assert_eq!(data.cookies[0]["expires"], 2_000_000_000_i64);
        assert_eq!(data.cookies[0]["sameSite"], "Lax");
        assert_eq!(data.bookmarks.len(), 1);
        assert_eq!(read(home, &found[1].id, home)?.bookmarks[0].title, "Y");
        assert!(read(home, "/etc", home).is_err());

        let zen = home.join(".config/zen/abc.Default (release)");
        fs::create_dir_all(&zen)?;
        fs::copy(fox.join("cookies.sqlite"), zen.join("cookies.sqlite"))?;
        let claw = home.join(".config/browser-claw/Default");
        fs::create_dir_all(&claw)?;
        fs::copy(chrome.join("Bookmarks"), claw.join("Bookmarks"))?;
        let found = sources(home);
        for (name, cookies, bookmarks) in [("Zen", 1, 0), ("BrowserClaw", 0, 1)] {
            let source = found.iter().find(|s| s.name == name).context(name)?;
            let data = read(home, &source.id, home)?;
            assert_eq!(
                (data.cookies.len(), data.bookmarks.len()),
                (cookies, bookmarks)
            );
        }
        Ok(())
    }

    #[test]
    fn reads_chromium_saved_passwords() -> Result<()> {
        use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join(".config/browser-claw/Default");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("Bookmarks"), r#"{"roots":{}}"#)?;
        let mut buffer = [0; 32];
        buffer[..5].copy_from_slice(b"senha");
        let mut sealed = b"v10".to_vec();
        sealed.extend_from_slice(
            cbc::Encryptor::<aes::Aes128>::new(&key(b"peanuts").into(), &[b' '; 16].into())
                .encrypt_padded::<Pkcs7>(&mut buffer, 5)
                .unwrap(),
        );
        let db = Connection::open(dir.join("Login Data"))?;
        db.execute_batch(
            "CREATE TABLE logins (origin_url, username_value, password_value, blacklisted_by_user)",
        )?;
        for (url, user, never) in [
            ("https://a.com/login", "ana", 0),
            ("https://b.com/", "bia", 1),
        ] {
            db.execute(
                "INSERT INTO logins VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![url, user, sealed, never],
            )?;
        }
        let found = sources(tmp.path());
        let data = read(tmp.path(), &found[0].id, tmp.path())?;
        assert_eq!(data.passwords.len(), 1);
        assert_eq!(data.passwords[0].username, "ana");
        assert_eq!(data.passwords[0].password, "senha");
        Ok(())
    }

    #[test]
    fn decrypts_the_fixed_linux_key() {
        use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
        let key = key(b"peanuts");
        let mut buffer = [0; 32];
        buffer[..6].copy_from_slice(b"sessao");
        let sealed = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into())
            .encrypt_padded::<Pkcs7>(&mut buffer, 6)
            .unwrap()
            .to_vec();
        assert_eq!(decrypt(&key, &sealed, 23).as_deref(), Some("sessao"));
    }
}
