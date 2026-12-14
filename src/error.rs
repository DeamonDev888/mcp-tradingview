use litemcp::ToolError;
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    SymbolNotFound,
    InvalidExchange,
    InvalidTimeframe,
    InvalidParameter,
    UpstreamRateLimit,
    UpstreamTimeout,
    UpstreamError,
    NoData,
    AuthRequired,
    InternalError,
}

impl ErrorCode {
    pub fn default_hint(self) -> &'static str {
        match self {
            Self::SymbolNotFound => {
                "Call tv_symbol_search to find the exact EXCHANGE:SYMBOL ticker, or check the exchange parameter."
            }
            Self::InvalidExchange => {
                "Read resource exchanges://list for supported exchanges, or pass an explicit EXCHANGE:SYMBOL ticker."
            }
            Self::InvalidTimeframe => {
                "Use a valid timeframe: 1m, 5m, 15m, 30m, 1h, 2h, 4h, 1D, 1W, or 1M."
            }
            Self::InvalidParameter => {
                "Check parameter bounds and types in the tool schema before retrying."
            }
            Self::UpstreamRateLimit => {
                "TradingView throttled the request; wait a few seconds before retrying once."
            }
            Self::UpstreamTimeout => {
                "TradingView timed out; reduce requested bars/limit or retry once."
            }
            Self::UpstreamError => {
                "Transient TradingView upstream error; retry once after a brief pause."
            }
            Self::NoData => {
                "No market data returned for this symbol/filter. Verify the symbol is actively traded or relax filters."
            }
            Self::AuthRequired => {
                "Configure valid TV_SESSION_ID and TV_SESSION_ID_SIGN in .env to access authenticated TradingView account APIs."
            }
            Self::InternalError => "Unexpected internal error; inspect server logs.",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(
            self,
            Self::UpstreamRateLimit | Self::UpstreamTimeout | Self::UpstreamError
        )
    }
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct TvError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub extras: Option<Value>,
}

impl TvError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            extras: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_extras(mut self, extras: Value) -> Self {
        self.extras = Some(extras);
        self
    }

    pub fn invalid_param(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParameter, message)
    }

    pub fn symbol_not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::SymbolNotFound, message)
    }

    pub fn upstream(message: impl Into<String>) -> Self {
        let msg = message.into();
        let lower = msg.to_lowercase();
        let code =
            if lower.contains("429") || lower.contains("rate limit") || lower.contains("throttl") {
                ErrorCode::UpstreamRateLimit
            } else if lower.contains("timed out") || lower.contains("timeout") {
                ErrorCode::UpstreamTimeout
            } else {
                ErrorCode::UpstreamError
            };
        Self::new(code, msg)
    }

    pub fn to_envelope(&self) -> Value {
        let hint = self
            .hint
            .as_deref()
            .unwrap_or_else(|| self.code.default_hint());
        let mut obj = serde_json::Map::new();
        obj.insert("code".into(), json!(self.code));
        obj.insert("message".into(), json!(self.message));
        obj.insert("hint".into(), json!(hint));
        obj.insert("retryable".into(), json!(self.code.retryable()));
        if let Some(Value::Object(extra_map)) = &self.extras {
            for (k, v) in extra_map {
                obj.insert(k.clone(), v.clone());
            }
        }
        json!({ "error": Value::Object(obj) })
    }

    pub fn into_tool_error(self) -> ToolError {
        let hint = self
            .hint
            .as_deref()
            .unwrap_or_else(|| self.code.default_hint());
        let full = format!("[{:?}] {} (hint: {})", self.code, self.message, hint);
        match self.code {
            ErrorCode::InvalidExchange
            | ErrorCode::InvalidTimeframe
            | ErrorCode::InvalidParameter
            | ErrorCode::SymbolNotFound => ToolError::invalid_input(full),
            ErrorCode::UpstreamRateLimit => ToolError::rate_limited(full).retry_after_ms(3000),
            ErrorCode::UpstreamTimeout => ToolError::timeout(full),
            ErrorCode::UpstreamError => ToolError::upstream(full),
            ErrorCode::NoData | ErrorCode::AuthRequired => ToolError::invalid_input(full),
            ErrorCode::InternalError => {
                // Transient-upstream heuristic from arena fork
                let lower = self.message.to_lowercase();
                if lower.contains("transient")
                    || lower.contains("upstream")
                    || lower.contains("rate limit")
                    || lower.contains("timed out")
                    || lower.contains("timeout")
                {
                    ToolError::upstream(full)
                } else {
                    ToolError::internal(full)
                }
            }
        }
    }
}

pub type TvResult<T> = Result<T, TvError>;
