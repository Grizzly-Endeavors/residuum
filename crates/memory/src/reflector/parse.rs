use chrono_tz::Tz;
use serde::Deserialize;

use crate::types::{Observation, ObservationLog, Visibility};
use residuum_core::time::now_local;
use residuum_inference::InferenceResponse;

#[derive(Deserialize)]
struct ReflectorJsonResponse {
    observations: Vec<ReflectorItem>,
}

#[derive(Deserialize)]
struct ReflectorItem {
    content: String,
    timestamp: String,
    visibility: Visibility,
}

#[derive(Debug)]
pub struct ReflectorTruncated {
    detail: String,
}

impl ReflectorTruncated {
    pub(super) fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ReflectorTruncated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "reflector response was cut off before its JSON was complete: {}",
            self.detail
        )
    }
}

impl std::error::Error for ReflectorTruncated {}

fn strip_reflector_code_fences(content: &str) -> &str {
    let stripped = residuum_inference::strip_code_fences(content);
    // An unclosed opening fence (e.g. "```json\n{\"observations\":...") means the
    // model was cut off before the closing fence; strip the opening line so
    // serde_json reaches EOF instead of failing on the leading backtick.
    if let Some(rest) = stripped.strip_prefix("```")
        && let Some((_, after_line)) = rest.split_once('\n')
    {
        return after_line.trim();
    }
    stripped
}

pub(super) fn parse_reflection_response(
    response: &InferenceResponse,
    tz: Tz,
) -> anyhow::Result<ObservationLog> {
    let trimmed = response.content.trim();
    let json_str = strip_reflector_code_fences(trimmed);

    if let Ok(typed) = serde_json::from_str::<ReflectorJsonResponse>(json_str) {
        let mut log = ObservationLog::new();
        for item in &typed.observations {
            if item.content.is_empty() {
                continue;
            }
            let timestamp = crate::parse_minute_timestamp(&item.timestamp, tz);
            log.observations.push(Observation {
                timestamp,
                source_episodes: None,
                visibility: item.visibility.clone(),
                content: item.content.clone(),
                source: crate::types::SourceTag::main(),
            });
        }
        return Ok(log);
    }

    tracing::debug!("reflector structured output failed, falling back to value-based parsing");
    let value: serde_json::Value = serde_json::from_str(json_str).map_err(|e| {
        if e.is_eof() || response.was_truncated() {
            anyhow::Error::new(ReflectorTruncated::new(format!(
                "{e}\nraw response: {trimmed}"
            )))
        } else {
            anyhow::anyhow!(
                "malformed reflector LLM response (not valid JSON): {e}\nraw response: {trimmed}"
            )
        }
    })?;

    let items = value.as_array().ok_or_else(|| {
        anyhow::anyhow!(
            "malformed reflector LLM response: expected a JSON array or \
             {{\"observations\": [...]}}, got neither\nraw response: {trimmed}"
        )
    })?;

    let mut log = ObservationLog::new();

    for item in items {
        let Some(obs_content) = item.get("content").and_then(serde_json::Value::as_str) else {
            continue;
        };

        if obs_content.is_empty() {
            continue;
        }

        let timestamp = item
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .map_or_else(|| now_local(tz), |ts| crate::parse_minute_timestamp(ts, tz));

        let visibility = item
            .get("visibility")
            .and_then(|v| serde_json::from_value::<Visibility>(v.clone()).ok())
            .unwrap_or_default();

        log.observations.push(Observation {
            timestamp,
            source_episodes: None,
            visibility,
            content: obs_content.to_string(),
            source: crate::types::SourceTag::main(),
        });
    }

    Ok(log)
}

#[cfg(test)]
mod tests {
    use residuum_inference::{InferenceResponse, StopReason};

    use super::*;

    fn response(content: &str, stop_reason: Option<StopReason>) -> InferenceResponse {
        let mut resp = InferenceResponse::new(content.to_string(), Vec::new());
        resp.stop_reason = stop_reason;
        resp
    }

    #[test]
    fn truncated_fenced_json_reports_reflector_truncated() {
        let resp = response(
            "```json\n{\"observations\":[{\"timestamp\":\"2026-03-01T12:00\",\"content\":\"cut off",
            None,
        );
        let err = parse_reflection_response(&resp, chrono_tz::UTC)
            .expect_err("truncated fenced JSON must fail");
        assert!(
            err.downcast_ref::<ReflectorTruncated>().is_some(),
            "expected ReflectorTruncated, got: {err:#}"
        );
    }

    #[test]
    fn max_tokens_finish_reason_reports_reflector_truncated() {
        let resp = response(
            "{\"observations\": [not valid json",
            Some(StopReason::MaxTokens),
        );
        let err = parse_reflection_response(&resp, chrono_tz::UTC)
            .expect_err("max_tokens malformed JSON must fail");
        assert!(
            err.downcast_ref::<ReflectorTruncated>().is_some(),
            "expected ReflectorTruncated, got: {err:#}"
        );
    }

    #[test]
    fn empty_response_reports_reflector_truncated() {
        let resp = response("", Some(StopReason::MaxTokens));
        let err =
            parse_reflection_response(&resp, chrono_tz::UTC).expect_err("empty response must fail");
        assert!(
            err.downcast_ref::<ReflectorTruncated>().is_some(),
            "expected ReflectorTruncated, got: {err:#}"
        );
    }
}
