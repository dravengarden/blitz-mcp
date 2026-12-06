//! SEP-2322 form/URL elicitation and stateless, authenticated continuations.
//!
//! A continuation carries integrity-protected application state, not an
//! authorization grant. The host must supply the original authenticated
//! principal on every round and re-authorize the operation as necessary.

mod codec;
mod elicitation;

pub use codec::{
    ContinuationClaims, ContinuationCodec, ContinuationState, RequestBinding, verify_claims,
};
pub use elicitation::{
    continue_prompt, continue_read, continue_tool, form_request, input_required, url_request,
    validate_responses,
};
pub use rmcp::model::{
    ElicitResult, ElicitationAction, InputRequest, InputRequests, InputRequiredResult,
    InputResponses,
};
