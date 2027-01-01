//! Optional IPv4 LAN transport. The desktop controls admission over its private UI channel.
mod chat;
pub(crate) mod media;
mod uploads;
mod wire;

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use crypto_box::{
    SecretKey,
    aead::rand_core::{OsRng, RngCore},
};
use flux_protocol::{tr, trf};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use zeroize::Zeroizing;

use crate::server::Daemon;

const INVITE_LIFETIME: Duration = Duration::from_secs(120);
const MAX_DEVICES: usize = 16;
#[cfg(not(test))]
const LISTEN_IP: Ipv4Addr = Ipv4Addr::UNSPECIFIED;
#[cfg(test)]
const LISTEN_IP: Ipv4Addr = Ipv4Addr::LOCALHOST;

#[derive(Default)]
pub(crate) struct Bridge(Mutex<State>);

#[derive(Default)]
struct State {
    listener: Option<JoinHandle<()>>,
    generation: u64,
    key: Option<SecretKey>,
    pairing: Option<Pairing>,
    uploads: uploads::Uploads,
    media: media::Cache,
}

enum Pairing {
    Invite {
        ticket: Zeroizing<String>,
        address: Ipv4Addr,
        deadline: Instant,
    },
    Pending {
        id: String,
        device: String,
        code: String,
        deadline: Instant,
    },
}

struct Settings {
    enabled: bool,
    port: u16,
    key: SecretKey,
}

fn settings(daemon: &Daemon) -> Result<Option<Settings>> {
    let row = daemon
        .db()
        .query_row(
            "SELECT enabled, port, secret FROM mobile_bridge WHERE singleton = 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    Zeroizing::new(row.get::<_, Vec<u8>>(2)?),
                ))
            },
        )
        .optional()?;
    row.map(|(enabled, port, key)| {
        Ok(Settings {
            enabled,
            port,
            key: SecretKey::from_slice(&key)?,
        })
    })
    .transpose()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn is_lan(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || (cfg!(test) && ip.is_loopback())
}

fn default_routes(routes: &str) -> impl Iterator<Item = (&str, u32)> {
    routes.lines().skip(1).filter_map(|line| {
        let mut fields = line.split_whitespace();
        let name = fields.next()?;
        let destination = fields.next()?;
        let _gateway = fields.next()?;
        let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
        let metric = fields.nth(2)?.parse().ok()?;
        let mask = fields.next()?;
        (destination == "00000000" && mask == "00000000" && flags & 1 != 0)
            .then_some((name, metric))
    })
}

fn lan_addresses() -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    lan_choices(
        &routes,
        interfaces.iter().filter_map(|interface| {
            let IpAddr::V4(ip) = interface.ip() else {
                return None;
            };
            let sysfs = std::path::Path::new("/sys/class/net").join(&interface.name);
            let physical_up = interface.is_oper_up() && sysfs.join("device").exists();
            Some((interface.name.as_str(), ip, physical_up))
        }),
    )
}

fn lan_choices<'a>(
    routes: &str,
    interfaces: impl Iterator<Item = (&'a str, Ipv4Addr, bool)>,
) -> (Option<Ipv4Addr>, Vec<Ipv4Addr>) {
    let routes: Vec<_> = default_routes(routes).collect();
    let mut ips = Vec::new();
    let mut candidates = Vec::new();
    for (name, ip, physical_up) in interfaces {
        if !is_lan(ip) {
            continue;
        }
        ips.push(ip);
        if physical_up {
            let metric = routes
                .iter()
                .filter_map(|&(dev, metric)| (dev == name).then_some(metric))
                .min()
                .unwrap_or(u32::MAX);
            candidates.push((ip.is_link_local(), metric, ip));
        }
    }
    ips.sort_unstable();
    ips.dedup();
    let suggested = candidates.into_iter().min().map(|(_, _, ip)| ip);
    (suggested, ips)
}

impl Bridge {
    pub(crate) async fn restore(&self, daemon: &Arc<Daemon>) {
        if let Ok(Some(config)) = settings(daemon)
            && config.enabled
            && let Ok(listener) = TcpListener::bind((LISTEN_IP, config.port)).await
        {
            self.0.lock().await.start(daemon, listener, config.key);
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.0.lock().await.stop().await;
    }

    pub(crate) async fn manage(
        &self,
        daemon: &Arc<Daemon>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let mut state = self.0.lock().await;
        let config = settings(daemon)?;
        state.expire_pairing();
        match method {
            "mobile.status" => {}
            "mobile.enable" if state.listener.is_none() => {
                let port = config.as_ref().map_or(0, |config| config.port);
                let listener = TcpListener::bind((LISTEN_IP, port)).await.map_err(|_| {
                    anyhow::anyhow!(tr!(
                        "Não foi possível abrir a porta da ponte Wi-Fi.",
                        "Could not open the Wi-Fi bridge port."
                    ))
                })?;
                let port = listener.local_addr()?.port();
                let key =
                    config.map_or_else(|| SecretKey::generate(&mut OsRng), |config| config.key);
                daemon.db().execute(
                    "INSERT INTO mobile_bridge VALUES (1, 1, ?1, ?2)
                     ON CONFLICT(singleton) DO UPDATE SET enabled = 1",
                    rusqlite::params![port, &Zeroizing::new(key.to_bytes())[..]],
                )?;
                state.start(daemon, listener, key);
            }
            "mobile.enable" => {}
            "mobile.disable" => {
                daemon
                    .db()
                    .execute("UPDATE mobile_bridge SET enabled = 0", [])?;
                state.stop().await;
            }
            "mobile.invite" => {
                ensure!(
                    state.key.is_some() && state.listener.is_some(),
                    tr!("Ative a ponte Wi-Fi.", "Turn on the Wi-Fi bridge.")
                );
                ensure!(
                    !matches!(state.pairing, Some(Pairing::Pending { .. })),
                    tr!(
                        "Decida sobre o pareamento atual.",
                        "Decide on the current pairing."
                    )
                );
                ensure!(
                    state.devices(daemon)?.len() < MAX_DEVICES,
                    tr!(
                        "Revogue um dispositivo para parear outro.",
                        "Revoke a device before pairing another."
                    )
                );
                let (suggested, addresses) = lan_addresses();
                let address = match params.get("address") {
                    None => suggested,
                    Some(value) => value
                        .as_str()
                        .and_then(|value| value.parse().ok())
                        .filter(|ip| addresses.contains(ip)),
                }
                .context(tr!(
                    "Escolha um endereço de rede local disponível.",
                    "Choose an available local network address."
                ))?;
                state.pairing = Some(Pairing::Invite {
                    ticket: Zeroizing::new(wire::encode(random::<32>())),
                    address,
                    deadline: Instant::now() + INVITE_LIFETIME,
                });
            }
            "mobile.confirm" | "mobile.reject" => {
                let Some(Pairing::Pending {
                    id, device, code, ..
                }) = &state.pairing
                else {
                    anyhow::bail!(tr!(
                        "O pedido de pareamento expirou.",
                        "The pairing request expired."
                    ));
                };
                ensure!(
                    params["id"].as_str() == Some(id),
                    tr!(
                        "O pedido de pareamento mudou.",
                        "The pairing request changed."
                    )
                );
                if method == "mobile.confirm" {
                    daemon.db().execute(
                        "INSERT INTO mobile_devices VALUES (?1, ?2) ON CONFLICT(id) DO UPDATE SET label = excluded.label",
                        rusqlite::params![device, trf!("Celular · {code}", "Phone · {code}")],
                    )?;
                }
                state.pairing = None;
            }
            "mobile.revoke" => {
                let id = params["id"].as_str().context("Missing device ID")?;
                daemon
                    .db()
                    .execute("DELETE FROM mobile_devices WHERE id = ?1", [id])?;
                state.uploads.revoke(id);
                state.media.clear();
                if matches!(&state.pairing, Some(Pairing::Pending { device, .. }) if device == id) {
                    state.pairing = None;
                }
            }
            _ => unreachable!(),
        }
        state.status(daemon)
    }
}

impl State {
    fn start(&mut self, daemon: &Arc<Daemon>, listener: TcpListener, key: SecretKey) {
        self.generation = self.generation.wrapping_add(1);
        self.key = Some(key);
        self.listener = Some(tokio::spawn(wire::listen(
            Arc::downgrade(daemon),
            listener,
            self.generation,
        )));
    }

    async fn stop(&mut self) {
        self.pairing = None;
        self.key = None;
        self.uploads = uploads::Uploads::default();
        self.media.clear();
        if let Some(task) = self.listener.take() {
            task.abort();
            let _ = task.await;
        }
    }

    fn expire_pairing(&mut self) {
        if self.pairing.as_ref().is_some_and(|pair| {
            let (Pairing::Invite { deadline, .. } | Pairing::Pending { deadline, .. }) = pair;
            Instant::now() >= *deadline
        }) {
            self.pairing = None;
        }
    }

    fn devices(&self, daemon: &Daemon) -> Result<Vec<Value>> {
        let db = daemon.db();
        let mut stmt = db.prepare("SELECT id, label FROM mobile_devices ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |row| {
                Ok(json!({"id": row.get::<_, String>(0)?, "label": row.get::<_, String>(1)?}))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn status(&self, daemon: &Daemon) -> Result<Value> {
        let config = settings(daemon)?;
        let pairing = match (&self.pairing, &self.key, &config) {
            (
                Some(Pairing::Invite {
                    ticket, address, ..
                }),
                Some(key),
                Some(config),
            ) => {
                let public = wire::encode(key.public_key().as_bytes());
                let port = config.port;
                json!({"qr": format!("flux-wifi:1:{address}:{port}:{public}:{}", ticket.as_str())})
            }
            (Some(Pairing::Pending { id, code, .. }), _, _) => json!({"id": id, "code": code}),
            _ => Value::Null,
        };
        let (suggested, addresses) = lan_addresses();
        Ok(json!({
            "enabled": config.as_ref().is_some_and(|config| config.enabled),
            "listening": self.listener.is_some(),
            "port": config.map(|config| config.port),
            "addresses": addresses,
            "suggested_address": suggested,
            "pairing": pairing,
            "devices": self.devices(daemon)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommends_active_lan_interface_and_keeps_bridges_in_advanced_choices() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask
                      docker0 00000000 00000001 0003 0 0 0 00000000
                      enp8s0 00000000 00000001 0003 0 0 800 00000000
                      wlan0 00000000 00000001 0003 0 0 600 00000000";
        let docker = Ipv4Addr::new(172, 17, 0, 1);
        let bridge = Ipv4Addr::new(172, 18, 0, 1);
        let wired = Ipv4Addr::new(10, 0, 0, 9);
        let wifi = Ipv4Addr::new(192, 168, 1, 22);
        let interfaces = [
            ("docker0", docker, false),
            ("br-6cc7fe826042", bridge, false),
            ("enp8s0", wired, true),
            ("wlan0", wifi, true),
        ];
        assert_eq!(
            lan_choices(routes, interfaces.into_iter()),
            (Some(wifi), vec![wired, docker, bridge, wifi]),
        );
        assert_eq!(
            lan_choices(routes, interfaces.into_iter().take(2)),
            (None, vec![docker, bridge]),
        );
    }
}
