"""Explicit draft schema/response variant selection."""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Literal

from blitz_mcp.protocol import JsonObject, NonEmpty, PolicyError, StrictModel, Tool


class Variant(StrictModel):
    id: NonEmpty
    description: str
    hints: JsonObject | None = None
    status: Literal["stable", "experimental", "deprecated"] | None = None


def select_variant(available: Sequence[str], selected: str | None = None) -> str:
    if not available or len(set(available)) != len(available):
        raise PolicyError("invalid_variants")
    chosen = available[0] if selected is None else selected
    if chosen not in available:
        raise PolicyError("unknown_variant")
    return chosen


@dataclass(frozen=True, slots=True)
class VariantCatalog:
    available: tuple[Variant, ...]
    catalogs: Mapping[str, Sequence[Tool]]

    def __post_init__(self) -> None:
        names = [item.id for item in self.available]
        select_variant(names)
        if set(names) != set(self.catalogs):
            raise PolicyError("invalid_variants")

    def select(self, selected: str | None = None) -> tuple[str, Sequence[Tool]]:
        name = select_variant([item.id for item in self.available], selected)
        return name, self.catalogs[name]
