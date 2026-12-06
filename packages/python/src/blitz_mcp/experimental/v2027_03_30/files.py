"""Metadata-first files and explicit upload_required planning (no implicit upload)."""

from __future__ import annotations

import base64
import binascii
import hashlib
import re
from collections.abc import Sequence
from typing import Annotated, Literal, Self

from pydantic import Field, StringConstraints, model_validator

from blitz_mcp.discovery import https_url
from blitz_mcp.protocol import (
    ContinuationToken,
    JsonObject,
    Milliseconds,
    NonEmpty,
    OpenModel,
    PolicyError,
    StrictModel,
    wire,
)

type FileId = Annotated[str, StringConstraints(min_length=1, max_length=128)]


class FileDigest(StrictModel):
    algorithm: Literal["sha-256"] = "sha-256"
    value: Annotated[str, StringConstraints(pattern=r"^[A-Za-z0-9_-]{43}$")]


class FileInput(OpenModel):
    id: FileId
    mime_type: NonEmpty
    size: Milliseconds
    name: str | None = None
    digest: FileDigest | None = None
    data: str | None = None


class UploadTarget(OpenModel):
    file_id: FileId
    credentials: Literal["omit", "include"]
    url: str | None = None
    path: str | None = None
    method: Literal["PUT", "POST"] | None = None
    headers: dict[str, str] | None = None
    expires_at: str | None = None
    form: JsonObject | None = None
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @model_validator(mode="after")
    def _target(self) -> Self:
        if (self.path is None) == (self.url is None):
            raise ValueError("Provide exactly one upload target")
        if self.url is not None:
            https_url(self.url)
        if self.path is not None and (
            re.fullmatch(r"/[^/].*", self.path) is None or "\\" in self.path
        ):
            raise ValueError("Invalid relative upload target")
        if self.form is not None and self.method != "POST":
            raise ValueError("Form upload requires POST")
        return self


class UploadRequired(StrictModel):
    result_type: Literal["upload_required"] = "upload_required"
    uploads: list[UploadTarget] = Field(min_length=1)
    request_state: ContinuationToken
    meta: JsonObject | None = Field(
        default=None, validation_alias="_meta", serialization_alias="_meta"
    )

    @model_validator(mode="after")
    def _unique(self) -> Self:
        if len({target.file_id for target in self.uploads}) != len(self.uploads):
            raise ValueError("Duplicate upload target")
        return self


def plan_uploads(
    files: Sequence[FileInput],
    *,
    max_size: int,
    upload_supported: bool,
) -> list[str]:
    """Check metadata and inline payload size/digest; return only missing payload ids."""
    if max_size < 0:
        raise ValueError("File size limit must not be negative")
    seen: set[str] = set()
    required: list[str] = []
    for item in files:
        if item.id in seen:
            raise PolicyError("duplicate_file_id")
        seen.add(item.id)
        if item.size > max_size:
            raise PolicyError("size_limit")
        if item.data is not None:
            try:
                if len(item.data) > ((max_size + 2) // 3) * 4:
                    raise PolicyError("size_limit")
                raw = base64.b64decode(item.data, validate=True)
            except binascii.Error as exc:
                raise PolicyError("invalid_file") from exc
            if len(raw) != item.size:
                raise PolicyError("size_mismatch")
            if item.digest is not None:
                digest = (
                    base64.urlsafe_b64encode(hashlib.sha256(raw).digest()).rstrip(b"=").decode()
                )
                if digest != item.digest.value:
                    raise PolicyError("digest_mismatch")
        elif item.size > 0:
            if not upload_supported:
                raise PolicyError("unsupported")
            required.append(item.id)
    return required


def upload_required(targets: Sequence[UploadTarget], state: ContinuationToken) -> JsonObject:
    return wire(UploadRequired(uploads=list(targets), request_state=state))
