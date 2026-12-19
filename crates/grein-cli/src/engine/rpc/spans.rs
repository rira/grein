use serde::Deserialize;
use serde_json::Value;

use super::super::ports::GreinEngine;
use super::super::types::EngineError;
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct ExecutionSpansParams {
    thread_id: String,
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "session.execution_spans" | "execution_spans" => {
            let args: ExecutionSpansParams = parse_params(params)?;
            if args.thread_id.trim().is_empty() {
                return Err(EngineError::InvalidParams(
                    "thread_id must not be empty".to_string(),
                ));
            }
            to_json(&engine.list_execution_spans(&args.thread_id).await?)?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}
