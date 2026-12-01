//! Typed, single-request decisions through OpenAI or Jev.
//!
//! ```no_run
//! use instructor_ai::decisions::{Choices, DecisionModel, DecisionsClient, Noul, Score};
//! use serde_json::json;
//!
//! /// Which team handles this ticket?
//! #[derive(Choices, Debug)]
//! enum Team {
//!     #[choice(examples = ["I was charged twice."])]
//!     Billing,
//!     Support,
//! }
//!
//! #[derive(DecisionModel)]
//! struct Ticket {
//!     team: Team,
//!     #[decision(Noul::new("Does the customer want a refund?"))]
//!     refund: f64,
//!     #[decision(Score::new("How urgent?", ["Routine", "Urgent"]).scale(0.0, 10.0))]
//!     urgency: f64,
//! }
//!
//! # async fn run() -> Result<(), instructor_ai::decisions::DecisionError> {
//! let client = DecisionsClient::from_provider("typesafe/jev-latest")?;
//! let ticket: Ticket = client.create(json!({"message": "I was charged twice."})).await?;
//! println!("{:?}: refund probability {}, urgency {}", ticket.team, ticket.refund, ticket.urgency);
//! # Ok(())
//! # }
//! ```
//!
//! A binary decision returns a probability, so a boolean field is rejected at compile time.
//!
//! ```compile_fail
//! use instructor_ai::decisions::{DecisionModel, Noul};
//! #[derive(DecisionModel)]
//! struct Ticket {
//!     #[decision(Noul::new("Duplicate charge?"))]
//!     duplicate: bool,
//! }
//! ```
//!
//! Choice labels must be unique.
//!
//! ```compile_fail
//! use instructor_ai::decisions::Choices;
//! #[derive(Choices)]
//! enum Team {
//!     Support,
//!     #[choice(value = "support")]
//!     Other,
//! }
//! ```

mod client;
mod questions;
mod schema;

pub use client::{BlockingDecisionsClient, DecisionsClient, DecisionsConfig};
pub use instruct_macros::{Choices, DecisionModel};
pub use questions::{
    Answers, Choice, Choices, DecisionModel, DecisionValue, Instructions, Level, NamedQuestion,
    Noul, Question, Score,
};
pub use schema::PreparedDecision;
pub use serde_json::Value;

/// Failures stay attributable to a stage of the request. HTTP failures
/// carry the response bytes when available, including non-JSON responses.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DecisionError {
    #[error("invalid decision request: {0}")]
    Request(String),
    #[error("decision request failed: {0}")]
    Transport(#[from] reqwest::Error),
    #[error(transparent)]
    HttpBody(#[from] crate::HttpBodyError),
    #[error("decision endpoint returned {status}")]
    Http {
        status: reqwest::StatusCode,
        body: Vec<u8>,
        request_id: Option<String>,
    },
    #[error("invalid decision response JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid decision answer: {0}")]
    Answer(String),
    #[error("decision model validation failed: {0}")]
    Validation(String),
}

impl DecisionError {
    /// Inspect the status, request ID and provider code of an HTTP failure.
    pub fn http_details(&self) -> Option<crate::HttpErrorDetails> {
        match self {
            Self::HttpBody(err) => Some(err.details.clone()),
            Self::Http {
                status,
                body,
                request_id,
            } => Some(crate::HttpErrorDetails::from_body(
                status.as_u16(),
                request_id.as_deref(),
                body,
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    OpenAi,
    TypeSafe,
    OpenRouter,
}

impl Provider {
    fn endpoint(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1/decisions",
            Self::TypeSafe => "https://api.typesafe.ai/v1/systemone",
            Self::OpenRouter => "https://openrouter.ai/api/alpha/decisions",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::TypeSafe => "TYPESAFE_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
        }
    }
}

#[derive(Clone)]
struct Route {
    provider: Provider,
    model: String,
}

impl Route {
    fn new(route: &str) -> Result<Self, DecisionError> {
        let (provider, model) = route
            .split_once('/')
            .filter(|(_, model)| !model.trim().is_empty())
            .ok_or_else(|| DecisionError::Request("expected provider/model".into()))?;
        let provider = match provider {
            "openai" => Provider::OpenAi,
            "typesafe" => Provider::TypeSafe,
            "openrouter" => Provider::OpenRouter,
            other => {
                return Err(DecisionError::Request(format!(
                    "unsupported decisions provider {other}"
                )))
            }
        };
        Ok(Self {
            provider,
            model: model.to_owned(),
        })
    }
}

/// How OpenAI chooses a reusable prefix of a decision's shared input.
#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptCacheMode {
    /// Let the service place a breakpoint at the end of the shared input.
    Implicit,
    /// Use only breakpoints marked in native input text and image parts.
    Explicit,
}

#[derive(Debug, Clone)]
enum Input {
    OpenAi(Value),
    Jev(Value),
}

/// Context drives instruction templates and validation. With only context,
/// Jev receives the object as state and OpenAI receives it as JSON text.
#[derive(Debug, Clone)]
pub struct DecisionRequest {
    context: Value,
    input: Option<Input>,
    images: std::collections::BTreeMap<String, crate::Media>,
    question_parts: std::collections::BTreeMap<String, Vec<Value>>,
    strict: bool,
    openai_options: serde_json::Map<String, Value>,
}

impl DecisionRequest {
    pub fn context(context: Value) -> Self {
        Self {
            context,
            input: None,
            images: Default::default(),
            question_parts: Default::default(),
            strict: true,
            openai_options: Default::default(),
        }
    }

    /// OpenAI text or a JSON array of native input items.
    pub fn input(input: impl Into<Value>) -> Self {
        Self {
            input: Some(Input::OpenAi(input.into())),
            ..Self::context(serde_json::json!({}))
        }
    }

    /// Send a string, array or object as the shared Jev state.
    /// Use with_context to supply values for templates and validation.
    pub fn state(state: impl Into<Value>) -> Self {
        Self {
            input: Some(Input::Jev(state.into())),
            ..Self::context(serde_json::json!({}))
        }
    }

    /// Attach a PNG or JPEG to the Jev request. Include the reference
    /// in the state, instructions or criteria. Supply bytes via Media::bytes.
    pub fn image(mut self, reference: impl Into<String>, image: crate::Media) -> Self {
        self.images.insert(reference.into(), image);
        self
    }

    /// Append literal OpenAI content parts to a named question after rendering
    /// its templates. Use input_json to preserve structured runtime values.
    pub fn question_parts(
        mut self,
        name: impl Into<String>,
        parts: impl IntoIterator<Item = Value>,
    ) -> Self {
        self.question_parts
            .entry(name.into())
            .or_default()
            .extend(parts);
        self
    }

    pub fn with_context(mut self, context: Value) -> Self {
        self.context = context;
        self
    }

    /// Partition OpenAI prompt cache reuse by key (up to 64 characters).
    pub fn prompt_cache_key(mut self, key: impl Into<String>) -> Self {
        self.openai_options
            .insert("prompt_cache_key".into(), Value::String(key.into()));
        self
    }

    /// Select how OpenAI writes prompt cache entries. The default is implicit.
    pub fn prompt_cache_mode(mut self, mode: PromptCacheMode) -> Self {
        self.openai_options.insert(
            "prompt_cache_options".into(),
            serde_json::json!({"mode":mode}),
        );
        self
    }

    /// Supply an opaque end-user identifier for OpenAI (up to 128 characters).
    pub fn safety_identifier(mut self, id: impl Into<String>) -> Self {
        self.openai_options
            .insert("safety_identifier".into(), Value::String(id.into()));
        self
    }

    /// Set the flag passed to application validation. Wire types and
    /// ranges are checked in both modes.
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }
}

impl From<Value> for DecisionRequest {
    fn from(context: Value) -> Self {
        Self::context(context)
    }
}
