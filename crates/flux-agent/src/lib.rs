//! SDK do agente de código do Flux (experimental).
//!
//! Um laço enxuto sobre a Responses API: quatro ferramentas, prefixo estável para o cache de
//! prompt, saídas limitadas e limpeza de contexto só quando necessário.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use flux_agent::{Agent, Auth, Event, Options};
//! let auth = Auth::api_key(std::env::var("OPENAI_API_KEY")?);
//! let mut agent = Agent::new(auth, Options::new("MODELO", "."))?;
//! agent
//!     .run("Corrija os testes", &flux_agent::AllowAll, &mut |event| {
//!         if let Event::Text(delta) = event {
//!             print!("{delta}");
//!         }
//!     })
//!     .await?;
//! # Ok(()) }
//! ```

pub mod acp;
mod agent;
mod api;
pub mod auth;
pub mod bridge;
pub mod cli;
mod context;
mod mcp;
pub mod oauth;
mod tools;

pub use agent::{Agent, AllowAll, Approver, Event, Inbox, Options, Outcome, Usage};
pub use api::{Api, ApiError, Model};
pub use auth::Auth;
pub use mcp::Server as McpServer;
