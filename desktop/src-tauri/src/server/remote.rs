use super::{ModelCapabilities, ModelMetadata, ServerApiError, ServerErrorResponse};
use crate::setup::ServerState;
use eyre::{bail, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;
use tokio::sync::Mutex;

pub struct RemoteConfig {
    pub url: String,
    pub api_key: String,
}

pub fn remote_config(app: &AppHandle) -> Result<Option<RemoteConfig>> {
    let store = app.store(crate::config::STORE_FILENAME)?;
    if !store
        .get("server.remote.enabled")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
    {
        return Ok(None);
    }
    Ok(Some(saved_remote_config(app)?))
}

pub fn saved_remote_config(app: &AppHandle) -> Result<RemoteConfig> {
    let store = app.store(crate::config::STORE_FILENAME)?;
    let string = |key: &str| {
        store
            .get(key)
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    Ok(RemoteConfig {
        url: string("server.remote.url"),
        api_key: string("server.remote.apiKey"),
    })
}

impl RemoteConfig {
    pub fn base_url(&self) -> Result<String> {
        let url = reqwest::Url::parse(self.url.trim()).context("Enter the remote server's full HTTP or HTTPS address")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            bail!("Enter an HTTP or HTTPS server address without credentials, query, or fragment");
        }
        Ok(url.as_str().trim_end_matches('/').to_owned())
    }

    pub async fn model(&self) -> Result<ModelMetadata> {
        remote_model(&remote_client(self)?, &self.base_url()?).await
    }
}

#[derive(serde::Serialize, Deserialize)]
pub struct CleanupResult {
    removed_files: u64,
    removed_bytes: u64,
}

pub async fn clear_transcription_files(cfg: &RemoteConfig) -> Result<CleanupResult> {
    let response = remote_client(cfg)?
        .delete(format!("{}/v1/transcription-files", cfg.base_url()?))
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .context("Could not contact the remote server")?;
    let status = response.status();
    if !status.is_success() {
        return Err(response_error(status, &response.text().await.unwrap_or_default()).into());
    }
    Ok(response.json().await.context("Invalid cleanup result from remote server")?)
}

pub fn remote_client(cfg: &RemoteConfig) -> Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    if !cfg.api_key.trim().is_empty() {
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", cfg.api_key.trim())).context("Invalid API key")?;
        bearer.set_sensitive(true);
        headers.insert(AUTHORIZATION, bearer);
    }
    Ok(super::process::client_builder()
        .default_headers(headers)
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

pub async fn remote_model(client: &reqwest::Client, url: &str) -> Result<ModelMetadata> {
    #[derive(Deserialize)]
    struct Model {
        id: String,
        capabilities: ModelCapabilities,
    }
    #[derive(Deserialize)]
    struct Models {
        data: Vec<Model>,
    }
    let response = client
        .get(format!("{url}/v1/models"))
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .context("Could not contact the remote server")?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(response_error(status, &body).into());
    }
    let model = response
        .json::<Models>()
        .await
        .context("Invalid model list from remote server")?
        .data
        .into_iter()
        .next()
        .ok_or_else(|| ServerApiError {
            code: "remote_no_model".into(),
            message: "The remote server has no loaded model".into(),
        })?;
    Ok(ModelMetadata {
        format: "remote".into(),
        name: Some(model.id),
        capabilities: model.capabilities,
    })
}

pub(super) fn response_error(status: reqwest::StatusCode, body: &str) -> ServerApiError {
    let parsed = serde_json::from_str::<ServerErrorResponse>(body)
        .ok()
        .map(|response| response.error);
    let (code, message) = parsed
        .map(|err| (err.code, err.message))
        .unwrap_or_else(|| (None, body.to_owned()));
    ServerApiError {
        code: code.unwrap_or_else(|| "remote_http_error".into()),
        message: format!("HTTP {status}: {message}"),
    }
}

/// Snapshot the selection for the whole job, including a possible local CPU retry.
pub enum Endpoint {
    Local,
    Remote(RemoteConfig),
}

impl Endpoint {
    pub fn configured(app: &AppHandle) -> Result<Self> {
        Ok(remote_config(app)?.map_or(Self::Local, Self::Remote))
    }

    pub async fn endpoint(&self, app: &AppHandle) -> Result<(reqwest::Client, String, bool)> {
        match self {
            Self::Remote(cfg) => Ok((remote_client(cfg)?, cfg.base_url()?, true)),
            Self::Local => {
                let state = app.state::<Mutex<ServerState>>();
                let guard = state.lock().await;
                let process = guard.process.as_ref().ok_or_else(|| ServerApiError {
                    code: "no_model".into(),
                    message: "Please load model first".into(),
                })?;
                Ok((process.client(), process.base_url(), false))
            }
        }
    }
}
