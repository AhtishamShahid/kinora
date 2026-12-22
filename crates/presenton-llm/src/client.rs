//! The provider-neutral client (port of `llmai/client.py`, `BaseClient` and
//! the provider configs).

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};
use serde_json::{Map, Value};

use crate::error::{LlmError, Result};
use crate::generation::{
    self, GenerationDefaults, GenerationParams, HistoryMode, ModelCapabilities, PreparedGeneration, Profile,
    ReasoningConfig, ReasoningEffort,
};
use crate::http::{Transport, UrlRewriter};
use crate::providers::{anthropic, bedrock, chatgpt, deepseek, google, openai};
use crate::types::{LlmTool, Message, Response, ResponseFormat, StreamEvent, ToolChoice};

/// OpenAI API flavour (`OpenAIApiType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiType {
    #[default]
    Completions,
    Responses,
}

/// Credentials for Vertex AI in project mode.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VertexCredentials {
    /// Application Default Credentials (`GOOGLE_APPLICATION_CREDENTIALS`,
    /// the gcloud well-known file, then the metadata server).
    #[default]
    Default,
    /// A service-account or authorized-user JSON document.
    Json(String),
    /// A ready OAuth access token.
    AccessToken(String),
}

/// Provider configuration (llmai's `*ClientConfig` classes).
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderConfig {
    OpenAi { api_key: String, base_url: Option<String>, api_type: ApiType, system_as_instructions: bool },
    Azure {
        api_type: ApiType,
        api_key: Option<String>,
        azure_ad_token: Option<String>,
        endpoint: Option<String>,
        base_url: Option<String>,
        api_version: String,
        deployment: Option<String>,
    },
    Vertex {
        api_key: Option<String>,
        base_url: Option<String>,
        project: Option<String>,
        location: Option<String>,
        credentials: VertexCredentials,
    },
    /// ChatGPT (Codex) subscription transport. `parallel_tool_calls` and
    /// `supports_reasoning_summary` are catalog-proven per-model overrides
    /// (Presenton's `CatalogChatGPTClient`).
    ChatGpt {
        access_token: String,
        base_url: Option<String>,
        account_id: Option<String>,
        session_id: Option<String>,
        parallel_tool_calls: Option<bool>,
        supports_reasoning_summary: Option<bool>,
    },
    DeepSeek { api_key: String, base_url: Option<String> },
    OpenRouter { api_key: String, base_url: Option<String> },
    Cerebras { api_key: String, base_url: Option<String> },
    Fireworks { api_key: String, base_url: Option<String> },
    Together { api_key: String, base_url: Option<String> },
    LmStudio { api_key: Option<String>, base_url: Option<String> },
    Google { api_key: String, base_url: Option<String> },
    Anthropic { api_key: String, base_url: Option<String> },
    Bedrock {
        region: String,
        api_key: Option<String>,
        aws_access_key_id: Option<String>,
        aws_secret_access_key: Option<String>,
        aws_session_token: Option<String>,
        profile_name: Option<String>,
    },
    LiteLlm { api_key: Option<String>, base_url: Option<String>, api_type: ApiType, extra_kwargs: Map<String, Value> },
}

impl ProviderConfig {
    /// `OpenAIClientConfig(api_key=..., base_url=...)` with completions.
    #[must_use]
    pub fn openai(api_key: impl Into<String>, base_url: Option<String>) -> Self {
        Self::OpenAi { api_key: api_key.into(), base_url, api_type: ApiType::Completions, system_as_instructions: false }
    }

    /// llmai's `provider` literal.
    #[must_use]
    pub fn provider(&self) -> &'static str {
        match self {
            Self::OpenAi { .. } => "openai",
            Self::Azure { .. } => "azure",
            Self::Vertex { .. } => "vertex",
            Self::ChatGpt { .. } => "chatgpt",
            Self::DeepSeek { .. } => "deepseek",
            Self::OpenRouter { .. } => "openrouter",
            Self::Cerebras { .. } => "cerebras",
            Self::Fireworks { .. } => "fireworks",
            Self::Together { .. } => "togetherai",
            Self::LmStudio { .. } => "lmstudio",
            Self::Google { .. } => "google",
            Self::Anthropic { .. } => "anthropic",
            Self::Bedrock { .. } => "bedrock",
            Self::LiteLlm { .. } => "litellm",
        }
    }
}

/// `_strip_or_none`.
pub(crate) fn strip_or_none(v: Option<&str>) -> Option<String> {
    v.map(crate::error::py_strip).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn required(v: &str, provider: &str, message: &str) -> Result<String> {
    let s = crate::error::py_strip(v);
    if s.is_empty() {
        return Err(LlmError::configuration(message).with_provider(provider));
    }
    Ok(s.to_owned())
}

/// A generation request (`client.generate(...)` keyword arguments).
#[derive(Debug, Clone, Default)]
pub struct GenerateRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub temperature: Option<f64>,
    pub tools: Option<Vec<LlmTool>>,
    pub tool_choice: Option<ToolChoice>,
    pub response_format: Option<ResponseFormat>,
    pub max_tokens: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub profile: Option<Profile>,
    pub reasoning: Option<ReasoningConfig>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub extra_body: Option<Map<String, Value>>,
}

impl GenerateRequest {
    #[must_use]
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self { model: model.into(), messages, ..Self::default() }
    }

    pub(crate) fn tools(&self) -> &[LlmTool] {
        self.tools.as_deref().unwrap_or_default()
    }
}

/// A stream of generation events.
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent>> + Send>>;

/// The resolved per-call inputs every provider receives.
#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub req: GenerateRequest,
    /// Messages after reasoning-history preparation.
    pub messages: Vec<Message>,
    pub max_tokens: i64,
    pub effort: Option<ReasoningEffort>,
    pub prepared: PreparedGeneration,
    pub started: Instant,
}

impl Call {
    pub fn duration(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
}

pub(crate) enum Backend {
    OpenAi(openai::OpenAiClient),
    ChatGpt(chatgpt::ChatGptClient),
    DeepSeek(deepseek::DeepSeekClient),
    Anthropic(anthropic::AnthropicClient),
    Google(google::GoogleClient),
    Bedrock(bedrock::BedrockClient),
}

/// A cached live capability discovery: when it ran and what it found.
pub(crate) type DiscoveryEntry = (Instant, Option<Map<String, Value>>);

pub(crate) struct Inner {
    pub backend: Backend,
    pub defaults: GenerationDefaults,
    pub transport: Arc<dyn Transport>,
    pub provider_name: &'static str,
    /// `_compatibility_cache`.
    pub compat: Mutex<HashMap<String, String>>,
    /// `_capability_discovery_cache`.
    pub discovery: Mutex<HashMap<String, DiscoveryEntry>>,
}

/// A configured provider client.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("provider", &self.inner.provider_name).finish_non_exhaustive()
    }
}

/// Default transport: a plain reqwest client with an optional URL rewriter.
#[must_use]
pub fn reqwest_transport(client: reqwest::Client, rewrite: Option<UrlRewriter>) -> Arc<dyn Transport> {
    Arc::new(crate::http::ReqwestTransport::new(client, rewrite))
}

impl Client {
    /// `get_client(config=...)`.
    pub fn new(config: ProviderConfig, defaults: GenerationDefaults, transport: Arc<dyn Transport>) -> Result<Self> {
        let provider = config.provider();
        let backend = build_backend(config).map_err(|e| e.with_provider(provider))?;
        let provider_name = match &backend {
            Backend::OpenAi(c) => c.flavor.provider_name(),
            Backend::ChatGpt(_) => "chatgpt",
            Backend::DeepSeek(_) => "deepseek",
            Backend::Anthropic(_) => "anthropic",
            Backend::Google(g) => {
                if g.vertex_mode {
                    "vertex"
                } else {
                    "google"
                }
            }
            Backend::Bedrock(_) => "bedrock",
        };
        Ok(Self {
            inner: Arc::new(Inner {
                backend,
                defaults,
                transport,
                provider_name,
                compat: Mutex::new(HashMap::new()),
                discovery: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// `PROVIDER_NAME`.
    #[must_use]
    pub fn provider_name(&self) -> &'static str {
        self.inner.provider_name
    }

    /// The generation defaults this client was built with.
    #[must_use]
    pub fn generation_defaults(&self) -> &GenerationDefaults {
        &self.inner.defaults
    }

    /// The ChatGPT session id (`x-opencode-session`), for ChatGPT clients.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        match &self.inner.backend {
            Backend::ChatGpt(c) => Some(&c.session_id),
            _ => None,
        }
    }

    /// `get_model_capabilities` including live discovery.
    pub async fn model_capabilities(&self, model: &str) -> ModelCapabilities {
        let defaults = &self.inner.defaults;
        let mut caps =
            generation::get_model_capabilities(model, Some(self.inner.provider_name), Some(&defaults.capability_overrides));
        if !defaults.discover_capabilities {
            return caps;
        }
        let unknown = caps.reasoning.supported().is_none()
            || caps.tool_call.supported().is_none()
            || caps.max_output_tokens.supported().is_none();
        if !(unknown || caps.is_stale(defaults.bundled_metadata_max_age_days)) {
            return caps;
        }
        let Some(live) = self.cached_live_capabilities(model).await else {
            return caps;
        };
        let qualified = format!("{}:{model}", self.inner.provider_name);
        let empty = Map::new();
        let app = defaults
            .capability_overrides
            .get(&qualified)
            .or_else(|| defaults.capability_overrides.get(model))
            .unwrap_or(&empty);
        caps.apply_live(&live, app);
        caps
    }

    async fn cached_live_capabilities(&self, model: &str) -> Option<Map<String, Value>> {
        if let Ok(cache) = self.inner.discovery.lock()
            && let Some((expires, value)) = cache.get(model)
            && *expires > Instant::now()
        {
            return value.clone();
        }
        let result = match &self.inner.backend {
            Backend::OpenAi(c) => c.discover(&self.inner, model).await.ok().flatten(),
            _ => None,
        };
        let ttl = if result.is_some() {
            self.inner.defaults.discovery_success_ttl_seconds
        } else {
            self.inner.defaults.discovery_failure_ttl_seconds
        };
        if let Ok(mut cache) = self.inner.discovery.lock() {
            cache.insert(model.to_owned(), (Instant::now() + Duration::from_secs(ttl), result.clone()));
        }
        result
    }

    /// `supports_thinking`.
    pub async fn supports_thinking(&self, model: &str) -> Option<bool> {
        self.model_capabilities(model).await.reasoning.supported()
    }

    /// `supports_tool_call`.
    pub async fn supports_tool_call(&self, model: &str) -> Option<bool> {
        self.model_capabilities(model).await.tool_call.supported()
    }

    /// `prepare_generation` (with provider-specific adjustments).
    pub async fn prepare_generation(&self, req: &GenerateRequest) -> Result<PreparedGeneration> {
        let caps = self.model_capabilities(&req.model).await;
        let params = GenerationParams {
            profile: req.profile,
            max_tokens: req.max_tokens,
            max_output_tokens: req.max_output_tokens,
            reasoning: req.reasoning.as_ref(),
            reasoning_effort: req.reasoning_effort.as_ref(),
            tools_requested: !req.tools().is_empty(),
        };
        if let Some(r) = &req.reasoning {
            r.validate()?;
        }
        let mut prepared = generation::prepare_generation(
            &req.model,
            Some(self.inner.provider_name),
            &self.inner.defaults,
            &params,
            caps,
        )?;
        match &self.inner.backend {
            Backend::Anthropic(_) => anthropic::adjust_prepared(&mut prepared),
            Backend::Google(_) => google::adjust_prepared(&mut prepared),
            _ => {}
        }
        Ok(prepared)
    }

    async fn call(&self, req: GenerateRequest) -> Result<Call> {
        for m in &req.messages {
            m.validate()?;
        }
        let prepared = self.prepare_generation(&req).await?;
        let messages = prepare_reasoning_history(&req.messages, prepared.reasoning.get_history());
        Ok(Call {
            max_tokens: prepared.max_output_tokens,
            effort: prepared.reasoning_effort(),
            prepared,
            messages,
            req,
            started: Instant::now(),
        })
    }

    /// Non-streaming generation.
    pub async fn generate(&self, req: &GenerateRequest) -> Result<Response> {
        let provider = self.inner.provider_name;
        let result = async {
            let call = self.call(req.clone()).await?;
            let inner = &self.inner;
            match &inner.backend {
                Backend::OpenAi(c) => c.generate(inner, call).await,
                Backend::ChatGpt(c) => c.generate(inner, call).await,
                Backend::DeepSeek(c) => c.generate(inner, call).await,
                Backend::Anthropic(c) => c.generate(inner, call).await,
                Backend::Google(c) => c.generate(inner, call).await,
                Backend::Bedrock(c) => c.generate(inner, call).await,
            }
        }
        .await;
        result.map(Response::finalize).map_err(|e| e.with_provider(provider))
    }

    /// Streaming generation: span markers, content/thinking/tool chunks and a
    /// final [`StreamEvent::Completion`]. Errors (including request
    /// validation) are yielded as the stream's last item.
    #[must_use]
    pub fn stream(&self, req: GenerateRequest) -> EventStream {
        let this = self.clone();
        let provider = self.inner.provider_name;
        let fut = async move {
            let call = match this.call(req).await {
                Ok(c) => c,
                Err(e) => return error_stream(e),
            };
            let inner = this.inner.clone();
            match &this.inner.backend {
                Backend::OpenAi(c) => c.stream(inner, call).await,
                Backend::ChatGpt(c) => c.stream(inner, call).await,
                Backend::DeepSeek(c) => c.stream(inner, call).await,
                Backend::Anthropic(c) => c.stream(inner, call).await,
                Backend::Google(c) => c.stream(inner, call).await,
                Backend::Bedrock(c) => c.stream(inner, call).await,
            }
        };
        Box::pin(futures::stream::once(fut).flatten().map(move |item| match item {
            Ok(StreamEvent::Completion(r)) => Ok(StreamEvent::Completion(Box::new(r.finalize()))),
            Ok(other) => Ok(other),
            Err(e) => Err(e.with_provider(provider)),
        }))
    }

    /// `list_available_models`.
    pub async fn list_available_models(&self) -> Result<Vec<String>> {
        let inner = &self.inner;
        let result = match &inner.backend {
            Backend::OpenAi(c) => c.list_models(inner).await,
            Backend::ChatGpt(c) => c.list_models(inner).await,
            Backend::DeepSeek(c) => c.list_models(inner).await,
            Backend::Anthropic(c) => c.list_models(inner).await,
            Backend::Google(c) => c.list_models(inner).await,
            Backend::Bedrock(_) => Err(LlmError::configuration(
                "Live model listing is not supported for provider 'bedrock'.",
            )),
        };
        result.map_err(|e| e.with_provider(inner.provider_name))
    }
}

pub(crate) fn error_stream(e: LlmError) -> EventStream {
    Box::pin(futures::stream::once(async move { Err(e) }))
}

/// `_prepare_reasoning_history`.
fn prepare_reasoning_history(messages: &[Message], mode: HistoryMode) -> Vec<Message> {
    if mode != HistoryMode::Disabled {
        return messages.to_vec();
    }
    messages
        .iter()
        .map(|m| match m {
            Message::Assistant(a) => {
                let mut a = a.clone();
                a.thinking = None;
                for t in &mut a.tool_calls {
                    t.thought_signature = None;
                }
                Message::Assistant(a)
            }
            other => other.clone(),
        })
        .collect()
}

#[allow(clippy::too_many_lines)]
fn build_backend(config: ProviderConfig) -> Result<Backend> {
    use openai::{Flavor, OpenAiClient};
    Ok(match config {
        ProviderConfig::OpenAi { api_key, base_url, api_type, system_as_instructions } => {
            let api_key = required(&api_key, "openai", "api_key is required")?;
            Backend::OpenAi(OpenAiClient::new(
                Flavor::OpenAi,
                api_key,
                openai::sdk_base_url(strip_or_none(base_url.as_deref())),
                api_type,
                system_as_instructions,
            ))
        }
        ProviderConfig::Azure { api_type, api_key, azure_ad_token, endpoint, base_url, api_version, deployment } => {
            let _ = deployment;
            let api_key = strip_or_none(api_key.as_deref());
            let ad_token = strip_or_none(azure_ad_token.as_deref());
            if api_key.is_some() && ad_token.is_some() {
                return Err(LlmError::configuration(
                    "Azure OpenAI auth is ambiguous. Configure either api_key or azure_ad_token, not both",
                ));
            }
            if api_key.is_none() && ad_token.is_none() {
                return Err(LlmError::configuration(
                    "Missing Azure OpenAI credentials. Provide api_key, azure_ad_token, or azure_ad_token_provider",
                ));
            }
            let base_url = strip_or_none(base_url.as_deref());
            let endpoint = strip_or_none(endpoint.as_deref());
            if base_url.is_some() && endpoint.is_some() {
                return Err(LlmError::configuration(
                    "Azure OpenAI endpoint is ambiguous. Configure either base_url or endpoint, not both",
                ));
            }
            if base_url.is_none() && endpoint.is_none() {
                return Err(LlmError::configuration("Missing Azure OpenAI endpoint. Provide base_url or endpoint"));
            }
            required(&api_version, "azure", "api_version is required")?;
            if api_type != ApiType::Responses {
                return Err(LlmError::configuration(
                    "Azure OpenAI chat completions are not supported by this client; use the Responses API",
                ));
            }
            let url = match (base_url, endpoint) {
                (Some(b), _) => format!("{}/", b.trim_end_matches('/')),
                (None, Some(e)) => format!("{}/openai/v1/", e.trim_end_matches('/')),
                (None, None) => unreachable_endpoint()?,
            };
            Backend::OpenAi(OpenAiClient::new(
                Flavor::Azure,
                api_key.or(ad_token).unwrap_or_default(),
                url,
                ApiType::Responses,
                false,
            ))
        }
        ProviderConfig::OpenRouter { api_key, base_url } => openai_compatible(
            Flavor::OpenRouter,
            &api_key,
            base_url,
            "https://openrouter.ai/api/v1",
        )?,
        ProviderConfig::Cerebras { api_key, base_url } => {
            openai_compatible(Flavor::Cerebras, &api_key, base_url, "https://api.cerebras.ai/v1")?
        }
        ProviderConfig::Fireworks { api_key, base_url } => {
            openai_compatible(Flavor::Fireworks, &api_key, base_url, "https://api.fireworks.ai/inference/v1")?
        }
        ProviderConfig::Together { api_key, base_url } => {
            openai_compatible(Flavor::Together, &api_key, base_url, "https://api.together.ai/v1")?
        }
        ProviderConfig::LmStudio { api_key, base_url } => {
            let resolved = strip_or_none(base_url.as_deref()).unwrap_or_else(|| "http://localhost:1234/v1".to_owned());
            let url = if resolved.trim_end_matches('/').ends_with("/v1") {
                resolved
            } else {
                format!("{}/v1", resolved.trim_end_matches('/'))
            };
            Backend::OpenAi(OpenAiClient::new(
                Flavor::LmStudio,
                strip_or_none(api_key.as_deref()).unwrap_or_else(|| "lm-studio".to_owned()),
                url,
                ApiType::Completions,
                false,
            ))
        }
        ProviderConfig::LiteLlm { api_key, base_url, api_type, extra_kwargs } => {
            let mut c = OpenAiClient::new(
                Flavor::LiteLlm,
                strip_or_none(api_key.as_deref()).unwrap_or_else(|| "EMPTY".to_owned()),
                openai::sdk_base_url(strip_or_none(base_url.as_deref())),
                api_type,
                false,
            );
            c.litellm_extra = extra_kwargs;
            Backend::OpenAi(c)
        }
        ProviderConfig::ChatGpt {
            access_token,
            base_url,
            account_id,
            session_id,
            parallel_tool_calls,
            supports_reasoning_summary,
        } => {
            let token = strip_or_none(Some(&access_token)).ok_or_else(|| {
                LlmError::configuration("Missing ChatGPT access token. Provide config.access_token")
            })?;
            Backend::ChatGpt(chatgpt::ChatGptClient::new(
                token,
                strip_or_none(base_url.as_deref()),
                strip_or_none(account_id.as_deref()),
                strip_or_none(session_id.as_deref()),
                parallel_tool_calls,
                supports_reasoning_summary,
            ))
        }
        ProviderConfig::DeepSeek { api_key, base_url } => {
            let key = strip_or_none(Some(&api_key))
                .ok_or_else(|| LlmError::configuration("Missing DeepSeek API key. Provide config.api_key"))?;
            Backend::DeepSeek(deepseek::DeepSeekClient::new(key, strip_or_none(base_url.as_deref())))
        }
        ProviderConfig::Anthropic { api_key, base_url } => {
            let key = required(&api_key, "anthropic", "api_key is required")?;
            Backend::Anthropic(anthropic::AnthropicClient::new(key, strip_or_none(base_url.as_deref())))
        }
        ProviderConfig::Google { api_key, base_url } => {
            let key = required(&api_key, "google", "api_key is required")?;
            Backend::Google(google::GoogleClient::gemini(&key, strip_or_none(base_url.as_deref())))
        }
        ProviderConfig::Vertex { api_key, base_url, project, location, credentials } => {
            let api_key = strip_or_none(api_key.as_deref());
            let project = strip_or_none(project.as_deref());
            let location = strip_or_none(location.as_deref());
            if api_key.is_some() && (project.is_some() || location.is_some() || credentials != VertexCredentials::Default)
            {
                return Err(LlmError::configuration(
                    "Vertex AI auth is ambiguous. Configure either api_key or project/location/credentials, not both",
                ));
            }
            Backend::Google(google::GoogleClient::vertex(
                api_key,
                strip_or_none(base_url.as_deref()),
                project,
                location,
                credentials,
            )?)
        }
        ProviderConfig::Bedrock {
            region,
            api_key,
            aws_access_key_id,
            aws_secret_access_key,
            aws_session_token,
            profile_name,
        } => {
            let region = required(&region, "bedrock", "region is required")?;
            let api_key = strip_or_none(api_key.as_deref());
            let key_id = strip_or_none(aws_access_key_id.as_deref());
            let secret = strip_or_none(aws_secret_access_key.as_deref());
            let token = strip_or_none(aws_session_token.as_deref());
            let profile = strip_or_none(profile_name.as_deref());
            let has_pair = key_id.is_some() || secret.is_some();
            let has_aws = has_pair || token.is_some() || profile.is_some();
            if api_key.is_some() && has_aws {
                return Err(LlmError::configuration(
                    "Bedrock auth is ambiguous. Configure either api_key or AWS credentials/profile, not both",
                ));
            }
            if key_id.is_some() != secret.is_some() {
                return Err(LlmError::configuration(
                    "Bedrock credentials require both aws_access_key_id and aws_secret_access_key",
                ));
            }
            if profile.is_some() && has_pair {
                return Err(LlmError::configuration(
                    "Bedrock auth is ambiguous. Configure either profile_name or aws_access_key_id/aws_secret_access_key",
                ));
            }
            if api_key.is_none() && !has_aws {
                return Err(LlmError::configuration(
                    "Missing Bedrock auth. Provide api_key, aws_access_key_id/aws_secret_access_key, or profile_name",
                ));
            }
            let auth = match (api_key, key_id, secret) {
                (Some(k), _, _) => bedrock::Auth::ApiKey(k),
                (None, None, None) if profile.is_some() => bedrock::Auth::Profile(profile.unwrap_or_default()),
                (None, Some(id), Some(secret)) => bedrock::Auth::SigV4 { key_id: id, secret, token },
                _ => return Err(LlmError::configuration("Bedrock credentials are incomplete")),
            };
            Backend::Bedrock(bedrock::BedrockClient::new(region, auth))
        }
    })
}

fn unreachable_endpoint() -> Result<String> {
    Err(LlmError::configuration("Missing Azure OpenAI endpoint for the Responses API"))
}

#[allow(clippy::needless_pass_by_value)]
fn openai_compatible(
    flavor: openai::Flavor,
    api_key: &str,
    base_url: Option<String>,
    default: &str,
) -> Result<Backend> {
    let key = required(api_key, flavor.provider_name(), "api_key is required")?;
    Ok(Backend::OpenAi(openai::OpenAiClient::new(
        flavor,
        key,
        strip_or_none(base_url.as_deref()).unwrap_or_else(|| default.to_owned()),
        ApiType::Completions,
        false,
    )))
}
