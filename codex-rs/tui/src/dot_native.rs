//! Headless entry points for the separate dot-native process.

pub use crate::app::native_room::View;
use crate::dot::transport::Client;
use crate::dot::transport::LoginChanged;
use crate::dot::transport::LoginError;
use crate::dot::transport::ResponseError;
use crate::legacy_core::config::Config;
use crate::legacy_core::config::ConfigBuilder;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::EmbeddedNetworkPolicy;
use codex_app_server_client::InProcessAppServerClient;
use codex_arg0::Arg0DispatchPaths;
use codex_config::CloudConfigBundleLoader;
use codex_config::LoaderOverrides;
use codex_exec_server::EnvironmentManager;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Serialize)]
pub struct Dot {
    dot_id: String,
    display_name: String,
    is_primary: bool,
    is_shared: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DirectoryError {
    Unavailable,
    LoginRequired,
    IdentityMismatch,
    LoginExpired,
    CatalogFailed,
    RoomUnavailable,
    SubscriptionFailed,
}

impl DirectoryError {
    pub(crate) fn room(err: anyhow::Error) -> Self {
        match Self::from(err) {
            Self::CatalogFailed => Self::RoomUnavailable,
            other => other,
        }
    }
}

impl From<anyhow::Error> for DirectoryError {
    fn from(err: anyhow::Error) -> Self {
        match err.downcast_ref::<LoginError>() {
            Some(LoginError::SignedOut | LoginError::Unsupported) => Self::LoginRequired,
            Some(LoginError::Mismatch) => Self::IdentityMismatch,
            None if err.is::<LoginChanged>() => Self::IdentityMismatch,
            None if err
                .downcast_ref::<ResponseError>()
                .is_some_and(|e| e.0 == 401) =>
            {
                Self::LoginExpired
            }
            None => Self::CatalogFailed,
        }
    }
}

/// Start the embedded server on the first list request. It owns no execution environment.
pub struct Directory {
    config: Config,
    server: InProcessAppServerClient,
}

impl Directory {
    pub async fn start() -> Result<Self, DirectoryError> {
        // Never silently pick up the interactive CLI's default home.
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())
            .ok_or(DirectoryError::Unavailable)?;
        // An embedded server otherwise refreshes installed plugins even for directory reads.
        let cli_overrides = vec![("features.plugins".to_string(), toml::Value::Boolean(false))];
        let mut config = ConfigBuilder::default()
            .codex_home(home)
            .cli_overrides(cli_overrides.clone())
            .without_project_context()
            .build()
            .await
            .map_err(|_| DirectoryError::Unavailable)?;
        let overrides = LoaderOverrides::default();
        let policy = EmbeddedNetworkPolicy::load(&overrides).await;
        policy.activate(&mut config);
        let environments = EnvironmentManager::without_environments(config.http_client_factory());
        let server = Box::pin(crate::start_embedded_app_server_with(
            Arg0DispatchPaths::default(),
            config.clone(),
            cli_overrides,
            overrides,
            /*strict_config*/ false,
            CloudConfigBundleLoader::default(),
            codex_feedback::CodexFeedback::new(),
            Arc::new(environments),
            policy,
            |mut args| {
                args.client_name = "dot-native".into();
                InProcessAppServerClient::start(args)
            },
        ))
        .await
        .map_err(|_| DirectoryError::Unavailable)?;
        Ok(Self { config, server })
    }

    pub async fn list(&self) -> Result<Vec<Dot>, DirectoryError> {
        let handle = AppServerRequestHandle::InProcess(self.server.request_handle());
        discover(&self.config, &handle).await
    }

    pub async fn open(&self, dot_id: Option<&str>) -> Result<View, DirectoryError> {
        let handle = AppServerRequestHandle::InProcess(self.server.request_handle());
        let client = Client::connect(&self.config, &handle)
            .await
            .map_err(DirectoryError::room)?;
        let profile = match dot_id {
            Some(id) => client
                .resolve_named_dot(id)
                .await
                .map_err(DirectoryError::room)?,
            None => client
                .primary()
                .await
                .map_err(DirectoryError::room)?
                .ok_or(DirectoryError::RoomUnavailable)?,
        };
        View::open(client, profile).await
    }

    pub async fn shutdown(self) -> std::io::Result<()> {
        self.server.shutdown().await
    }
}

async fn discover(
    config: &Config,
    handle: &AppServerRequestHandle,
) -> Result<Vec<Dot>, DirectoryError> {
    let client = Client::connect(config, handle).await?;
    let catalog = client.catalog().await?;
    // Discard pages if the local account changed while the last request was in flight.
    client.check_login().await?;
    Ok(catalog
        .entries
        .into_iter()
        .map(|entry| Dot {
            is_primary: catalog.primary_id.as_ref() == Some(&entry.id),
            is_shared: entry.shared(),
            dot_id: entry.id,
            display_name: entry.display_name,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_test_support::ChatGptAuthFixture;
    use app_test_support::write_chatgpt_auth;
    use pretty_assertions::assert_eq;
    use wiremock::MockServer;

    #[tokio::test]
    async fn mismatched_embedded_login_never_reaches_the_catalog() -> anyhow::Result<()> {
        let http = MockServer::start().await;
        let local_home = tempfile::tempdir()?;
        let server_home = tempfile::tempdir()?;
        let mut local = core_test_support::load_default_config_for_test(&local_home).await;
        let mut server_config = core_test_support::load_default_config_for_test(&server_home).await;
        for (config, account) in [(&mut local, "local"), (&mut server_config, "server")] {
            config.chatgpt_base_url = http.uri();
            write_chatgpt_auth(
                config.codex_home.as_path(),
                ChatGptAuthFixture::new(account)
                    .account_id(account)
                    .chatgpt_account_id(account),
                config.cli_auth_credentials_store_mode,
            )?;
        }
        let server = crate::start_embedded_app_server_for_picker(&server_config)
            .await
            .expect("start embedded app server");
        let result = discover(&local, &server.request_handle()).await;
        server.shutdown().await?;
        assert_eq!(result.err(), Some(DirectoryError::IdentityMismatch));
        assert!(
            http.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| {
                    !request.url.path().starts_with("/tbo")
                        && !request.url.path().starts_with("/messaging")
                })
        );
        Ok(())
    }
}
