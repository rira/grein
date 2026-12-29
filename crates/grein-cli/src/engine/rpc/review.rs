use grein_core::model::ReviewItemId;
use grein_core::review_inbox::{
    ResolveReviewItemInput, ReviewInboxFilter, UpdateReviewItemInput, UpsertReviewItemInput,
};
use serde::Deserialize;
use serde_json::Value;

use super::super::ports::GreinEngine;
use super::super::types::EngineError;
use super::{parse_params, to_json};

#[derive(Deserialize)]
struct GetReviewItemParams {
    id: ReviewItemId,
}

pub(super) async fn route(
    engine: &dyn GreinEngine,
    method: &str,
    params: &Value,
) -> Result<Option<Value>, EngineError> {
    let value = match method {
        "review.upsert" => {
            let input: UpsertReviewItemInput = parse_params(params)?;
            to_json(&engine.upsert_review_item(input).await?)?
        }
        "review.update" => {
            let input: UpdateReviewItemInput = parse_params(params)?;
            to_json(&engine.update_review_item(input).await?)?
        }
        "review.resolve" => {
            let input: ResolveReviewItemInput = parse_params(params)?;
            to_json(&engine.resolve_review_item(input).await?)?
        }
        "review.get" => {
            let args: GetReviewItemParams = parse_params(params)?;
            to_json(&engine.get_review_item(&args.id).await?)?
        }
        "review.list" => {
            let filter = if params.is_null() {
                ReviewInboxFilter::default()
            } else {
                parse_params(params)?
            };
            to_json(&engine.list_review_items(filter).await?)?
        }
        "workspace.blackboard" => to_json(&engine.list_blackboard_entries().await?)?,
        _ => return Ok(None),
    };
    Ok(Some(value))
}
