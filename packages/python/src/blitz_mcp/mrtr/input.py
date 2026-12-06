"""SEP-2322 form and URL elicitation with strict, non-nested form inputs."""

from __future__ import annotations

from typing import Literal, Self

from pydantic import Field, field_validator, model_validator

from blitz_mcp.discovery import https_url
from blitz_mcp.protocol import (
    ContinuationToken,
    JsonObject,
    NonEmpty,
    OpenModel,
    PolicyError,
    StrictModel,
    application_validator,
    object_value,
    wire,
)


class FormParams(StrictModel):
    mode: Literal["form"] = "form"
    message: NonEmpty
    requested_schema: JsonObject

    @model_validator(mode="after")
    def _schema(self) -> Self:
        schema = self.requested_schema
        application_validator(schema)
        if schema.get("type") != "object":
            raise ValueError("Expected a flat object schema")
        for prop in object_value(schema.get("properties")).values():
            definition = object_value(prop)
            if definition.get("type") == "array":
                if object_value(definition.get("items")).get("type") != "string":
                    raise ValueError("Only string arrays are permitted")
            elif definition.get("type") not in ("boolean", "string", "integer", "number"):
                raise ValueError("Only primitive form fields are permitted")
        return self


class UrlParams(StrictModel):
    mode: Literal["url"] = "url"
    message: NonEmpty
    url: str

    _https = field_validator("url")(https_url)


class InputRequest(StrictModel):
    method: Literal["elicitation/create"] = "elicitation/create"
    params: FormParams | UrlParams


class ElicitResult(StrictModel):
    action: Literal["accept", "decline", "cancel"]
    content: dict[str, str | int | float | bool | list[str]] | None = None

    @model_validator(mode="after")
    def _accepted_only(self) -> Self:
        if self.action != "accept" and self.content is not None:
            raise ValueError("Only accepted forms carry content")
        return self


class InputRequired(OpenModel):
    result_type: Literal["input_required"] = "input_required"
    input_requests: dict[str, InputRequest] = Field(min_length=1)
    request_state: ContinuationToken
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )


def form(message: str, schema: JsonObject) -> InputRequest:
    return InputRequest(params=FormParams(message=message, requested_schema=schema))


def url_input(message: str, url: str) -> InputRequest:
    return InputRequest(params=UrlParams(message=message, url=url))


def input_required(
    requests: dict[str, InputRequest],
    state: ContinuationToken,
) -> JsonObject:
    return wire(InputRequired(input_requests=requests, request_state=state))


def validate_response(request: InputRequest, response: ElicitResult) -> None:
    if response.action != "accept":
        return
    if isinstance(request.params, UrlParams):
        if response.content is not None:
            raise PolicyError("invalid_input_response")
    else:
        schema = request.params.requested_schema
        content = response.content or {}
        if set(content) - object_value(
            schema.get("properties")
        ).keys() or not application_validator(schema).is_valid(content):
            raise PolicyError("invalid_input_response")


def validate_responses(
    requests: dict[str, InputRequest],
    responses: dict[str, JsonObject],
) -> dict[str, ElicitResult]:
    if requests.keys() != responses.keys():
        raise PolicyError("invalid_input_response")
    parsed = {key: ElicitResult.model_validate(response) for key, response in responses.items()}
    for key, response in parsed.items():
        validate_response(requests[key], response)
    return parsed
