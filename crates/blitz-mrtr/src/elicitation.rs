use blitz_protocol::{ContinuationToken, Error, Result, from_json, profile, to_json};
use rmcp::model::{
    CallToolRequestParams, GetPromptRequestParams, InputRequest, InputRequests,
    InputRequiredResult, InputResponses, ReadResourceRequestParams,
};
use serde_json::{Value, json};

/// Construct a released form-mode input request with a primitive schema.
///
/// # Errors
/// Rejects an invalid message or elicitation form schema.
pub fn form_request(message: &str, schema: Value) -> Result<InputRequest> {
    profile::application_schema(&schema)?;
    let mut params = json!({"message":message,"mode":"form"});
    params["requestedSchema"] = schema;
    profile::check("mrtr", "ElicitRequestFormParams", &params)?;
    from_json(json!({"method":"elicitation/create","params":params}))
}

/// Construct a released URL-mode input request. The URL is presented to
/// the client; the library does not open it or perform network authorization.
///
/// # Errors
/// Rejects malformed or non-HTTPS URL-mode parameters.
pub fn url_request(message: &str, url: &str) -> Result<InputRequest> {
    let params = json!({"message":message,"mode":"url","url":url});
    profile::check("mrtr", "ElicitRequestURLParams", &params)?;
    from_json(json!({"method":"elicitation/create","params":params}))
}

/// Build a released `input_required` result for the given input requests and
/// opaque server-owned continuation state.
///
/// # Errors
/// Rejects invalid/empty input requests or a nonconforming result.
pub fn input_required(
    requests: InputRequests,
    token: &ContinuationToken,
) -> Result<InputRequiredResult> {
    let result = InputRequiredResult::new(Some(requests), Some(token.as_str().into()));
    profile::check("mrtr", "InputRequiredResult", &to_json(&result)?)?;
    Ok(result)
}

/// Check all outstanding response IDs and payloads against the input requests.
/// Decline/cancel are valid outcomes; only the application decides whether to
/// act on an accepted response. URL completion must be verified by the host.
///
/// # Errors
/// Rejects missing/unexpected IDs, invalid response values or form mismatch.
pub fn validate_responses(requests: &InputRequests, responses: &InputResponses) -> Result<()> {
    if requests.len() != responses.len() || !requests.keys().eq(responses.keys()) {
        return Err(Error::new("input_mismatch"));
    }
    for (id, request) in requests {
        let value = to_json(request)?;
        profile::check("mrtr", "ElicitRequest", &value)?;
        let response = &responses[id];
        profile::check("mrtr", "ElicitResult", response)?;
        if response["action"] == "accept" && value["params"].get("requestedSchema").is_some() {
            let schema = &value["params"]["requestedSchema"];
            if !profile::application_schema(schema)?.is_valid(&response["content"]) {
                return Err(Error::new("input_mismatch"));
            }
        } else if response.get("content").is_some() {
            return Err(Error::new("input_mismatch"));
        }
    }
    Ok(())
}

fn continuation(
    result: &InputRequiredResult,
    responses: &InputResponses,
) -> Result<ContinuationToken> {
    profile::check("mrtr", "InputRequiredResult", &to_json(result)?)?;
    let requests = result
        .input_requests
        .as_ref()
        .ok_or(Error::new("input_mismatch"))?;
    validate_responses(requests, responses)?;
    ContinuationToken::new(
        result
            .request_state
            .as_deref()
            .ok_or(Error::new("invalid_continuation"))?,
    )
}

/// Prepare the next round of the original tool call, retaining name and args.
/// The client echoes opaque requestState unchanged.
///
/// # Errors
/// Returns an error if the input-required result or responses are invalid.
pub fn continue_tool(
    original: &CallToolRequestParams,
    result: &InputRequiredResult,
    responses: InputResponses,
) -> Result<CallToolRequestParams> {
    let state = continuation(result, &responses)?;
    Ok(original
        .clone()
        .with_request_state(state.into_string())
        .with_input_responses(responses))
}

/// Prepare the next round of the original resource read.
///
/// # Errors
/// Returns an error if the input-required result or responses are invalid.
pub fn continue_read(
    original: &ReadResourceRequestParams,
    result: &InputRequiredResult,
    responses: InputResponses,
) -> Result<ReadResourceRequestParams> {
    let state = continuation(result, &responses)?;
    Ok(original
        .clone()
        .with_request_state(state.into_string())
        .with_input_responses(responses))
}

/// Prepare the next round of the original prompt request.
///
/// # Errors
/// Returns an error if the input-required result or responses are invalid.
pub fn continue_prompt(
    original: &GetPromptRequestParams,
    result: &InputRequiredResult,
    responses: InputResponses,
) -> Result<GetPromptRequestParams> {
    let state = continuation(result, &responses)?;
    Ok(original
        .clone()
        .with_request_state(state.into_string())
        .with_input_responses(responses))
}
